//! The cache of rollup results (`rollup_result_cache.go`). Its persisted form is the one of
//! Go: a [`vm_cache::workingsetcache`] next to a `.key.prefix` file.

mod metainfo;
mod reset;
#[cfg(test)]
pub(crate) mod tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use metricsql::Expr;
use parking_lot::{Mutex, RwLock};
use vm_cache::fastcache::Stats;
use vm_cache::workingsetcache;
use vm_encoding::encoding::{compress_zstd_level, decompress_zstd, marshal_int64, marshal_uint64, unmarshal_uint64};
use vm_runtime::metrics::{Counter, get_or_create_counter, get_or_create_gauge};
use vm_runtime::querytracer::Tracer;
use vm_runtime::{clock, errorf, flag, gofmt, infof, memory, panicf};
use vm_util::stringsutil::limit_string_len;

use self::metainfo::{Key, Metainfo};
use crate::promql::eval::{DISABLE_CACHE, has_duplicate_series};
use crate::promql::eval_config::EvalConfig;
use crate::promql::timeseries::{Timeseries, marshal_timeseries_fast, unmarshal_timeseries_fast};
use crate::storage::{TagFilter, timestamp_to_human_readable_format as human};

pub use reset::{DISABLE_AUTO_CACHE_RESET, IngestedRow, reset_rollup_result_cache_if_needed};

flag!(pub CACHE_TIMESTAMP_OFFSET: Duration, "search.cacheTimestampOffset", Duration::from_secs(5 * 60),
    "The maximum duration since the current time for response data, which is always queried from the original raw data, without using the response cache. Increase this value if you see gaps in responses due to time synchronization issues between VictoriaMetrics and data sources. See also -search.disableAutoCacheReset");
flag!(pub RESET_ROLLUP_RESULT_CACHE_ON_STARTUP: bool, "search.resetRollupResultCacheOnStartup", false,
    "Whether to reset rollup result cache on startup. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#rollup-result-cache . See also -search.disableCache");

/// Increment this value every time the format of the cache changes.
const CACHE_VERSION: u8 = 11;

const TYPE_SERIES: u8 = 0;
const TYPE_INSTANT_VALUES: u8 = 1;

pub(crate) struct Metrics {
    pub requests: Arc<Counter>,
    pub full_hits: Arc<Counter>,
    pub partial_hits: Arc<Counter>,
    pub misses: Arc<Counter>,
    resets: Arc<Counter>,
}

pub(crate) fn metrics() -> &'static Metrics {
    static METRICS: LazyLock<Metrics> = LazyLock::new(|| Metrics {
        requests: get_or_create_counter("vm_rollup_result_cache_requests_total"),
        full_hits: get_or_create_counter("vm_rollup_result_cache_full_hits_total"),
        partial_hits: get_or_create_counter("vm_rollup_result_cache_partial_hits_total"),
        misses: get_or_create_counter("vm_rollup_result_cache_miss_total"),
        resets: get_or_create_counter("vm_rollup_result_cache_resets_total"),
    });
    &METRICS
}

vm_runtime::counter!(TOO_BIG_ROLLUP_RESULTS, "vm_too_big_rollup_results_total");

static KEY_PREFIX: AtomicU64 = AtomicU64::new(0);
static KEY_SUFFIX: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(clock::now_nanos() as u64));

fn rollup_result_cache_size() -> usize {
    static SIZE: LazyLock<usize> = LazyLock::new(|| match memory::allowed() / 16 {
        0 => 1024 * 1024,
        n => n,
    });
    *SIZE
}

struct Global {
    cache: Option<Arc<RollupResultCache>>,
    /// Where the cache is persisted; empty if it isn't.
    path: PathBuf,
}

static GLOBAL: RwLock<Global> = RwLock::new(Global { cache: None, path: PathBuf::new() });

/// Returns the initialized cache, or a small one for tests.
pub(crate) fn global() -> Arc<RollupResultCache> {
    if let Some(cache) = &GLOBAL.read().cache {
        return cache.clone();
    }
    GLOBAL
        .write()
        .cache
        .get_or_insert_with(|| Arc::new(RollupResultCache { c: workingsetcache::Cache::new(1024 * 1024) }))
        .clone()
}

/// Initializes the cache. It isn't persisted if `cache_path` is empty.
///
/// [`stop_rollup_result_cache`] must be called when the cache isn't needed anymore.
pub fn init_rollup_result_cache(cache_path: impl AsRef<Path>) {
    let path = cache_path.as_ref();
    let start = clock::monotonic_nanos();
    let size = rollup_result_cache_size();
    let persisted = !path.as_os_str().is_empty();
    let reset_on_startup = *RESET_ROLLUP_RESULT_CACHE_ON_STARTUP.get();
    let shown_path = path.to_string_lossy();
    let c = if persisted {
        if reset_on_startup {
            infof!(
                "removing rollupResult cache at {} because -search.resetRollupResultCacheOnStartup command-line flag is set",
                gofmt::Quoted(&shown_path)
            );
            vm_fs::fs::must_remove_dir(path);
        } else {
            infof!("loading rollupResult cache from {}...", gofmt::Quoted(&shown_path));
        }
        let c = workingsetcache::Cache::load(path, size);
        load_key_prefix(path);
        c
    } else {
        KEY_PREFIX.store(new_key_prefix(), Ordering::Relaxed);
        workingsetcache::Cache::new(size)
    };
    if *DISABLE_CACHE.get() && persisted && !reset_on_startup {
        c.reset();
    }
    let cache = Arc::new(RollupResultCache { c });
    if persisted {
        let stats = cache.stats();
        infof!(
            "loaded rollupResult cache from {} in {:.3} seconds; entriesCount: {}, sizeBytes: {}",
            gofmt::Quoted(&shown_path),
            (clock::monotonic_nanos() - start) as f64 / 1e9,
            stats.entries_count,
            stats.bytes_size
        );
    }
    *GLOBAL.write() = Global { cache: Some(cache), path: path.to_path_buf() };
    metrics();
    register_gauges();
}

/// The gauges read the current cache, so they stay valid after a new initialization.
fn register_gauges() {
    let gauge = |name: &str, value: fn(&Stats) -> u64| {
        let name = format!(r#"{name}{{type="promql/rollupResult"}}"#);
        get_or_create_gauge(&name, move || value(&cached_stats()) as f64);
    };
    gauge("vm_cache_entries", |s| s.entries_count);
    gauge("vm_cache_size_bytes", |s| s.bytes_size);
    gauge("vm_cache_size_max_bytes", |s| s.max_bytes_size);
    gauge("vm_cache_requests_total", |s| s.get_calls);
    gauge("vm_cache_misses_total", |s| s.misses);
    get_or_create_gauge(r#"vm_cache_mode{type="promql/rollupResult"}"#, || f64::from(global().c.mode()));
}

/// The stats of the cache, refreshed at most once per 2 seconds.
fn cached_stats() -> Stats {
    static STATS: LazyLock<Mutex<(u64, Stats)>> = LazyLock::new(Mutex::default);
    let mut stats = STATS.lock();
    if clock::now_secs().saturating_sub(stats.0) >= 2 {
        *stats = (clock::now_secs(), global().stats());
    }
    stats.1
}

/// Saves the cache if it is persisted and drops it.
pub fn stop_rollup_result_cache() {
    let mut global = GLOBAL.write();
    let Some(cache) = global.cache.take() else { return };
    if !global.path.as_os_str().is_empty() {
        cache.c.must_save(&global.path);
        save_key_prefix(&global.path);
    }
    cache.c.stop();
}

/// Makes all the cached results unreachable.
pub fn reset_rollup_result_cache() {
    metrics().resets.inc();
    KEY_PREFIX.fetch_add(1, Ordering::Relaxed);
    infof!("rollupResult cache has been cleared");
}

fn new_key_prefix() -> u64 {
    let mut buf = [0u8; 8];
    let random = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut buf));
    if let Err(err) = random {
        panicf!("FATAL: cannot read random data for rollupResultCacheKeyPrefix: {}", err);
    }
    unmarshal_uint64(&buf)
}

fn key_prefix_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".key.prefix");
    PathBuf::from(s)
}

fn load_key_prefix(path: &Path) {
    let path = key_prefix_path(path);
    let prefix = if !vm_fs::fs::is_path_exist(&path) {
        new_key_prefix()
    } else {
        match std::fs::read(&path) {
            Ok(data) if data.len() == 8 => unmarshal_uint64(&data),
            Ok(data) => {
                errorf!(
                    "unexpected size of {}; want 8 bytes; got {} bytes; reset rollupResult cache",
                    path.display(),
                    data.len()
                );
                new_key_prefix()
            }
            Err(err) => {
                errorf!("cannot load {}: {}; reset rollupResult cache", path.display(), err);
                new_key_prefix()
            }
        }
    };
    KEY_PREFIX.store(prefix, Ordering::Relaxed);
}

fn save_key_prefix(path: &Path) {
    let mut data = Vec::new();
    marshal_uint64(&mut data, KEY_PREFIX.load(Ordering::Relaxed));
    vm_fs::fs::must_write_atomic(key_prefix_path(path), &data, true);
}

fn cache_key(key_type: u8, expr: &Expr, window: i64, step: i64, etfs: &[Vec<TagFilter>]) -> Vec<u8> {
    let mut dst = vec![CACHE_VERSION];
    marshal_uint64(&mut dst, KEY_PREFIX.load(Ordering::Relaxed));
    dst.push(key_type);
    marshal_int64(&mut dst, window);
    marshal_int64(&mut dst, step);
    for (i, etf) in etfs.iter().enumerate() {
        for f in etf {
            f.marshal(&mut dst);
        }
        if i + 1 < etfs.len() {
            dst.push(b'|');
        }
    }
    dst.extend_from_slice(expr.to_string().as_bytes());
    dst
}

/// The query of a trace message.
fn traced_query(expr: &Expr) -> String {
    limit_string_len(&expr.to_string(), 300).to_string()
}

fn traced_child(qt: &Tracer, message: impl FnOnce() -> String) -> Tracer {
    if qt.enabled() { qt.new_child(format_args!("{}", message())) } else { qt.clone() }
}

pub(crate) struct RollupResultCache {
    c: workingsetcache::Cache,
}

impl RollupResultCache {
    fn stats(&self) -> Stats {
        let mut stats = Stats::default();
        self.c.update_stats(&mut stats);
        stats
    }

    pub fn get_instant_values(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64) -> Vec<Timeseries> {
        let qt = traced_child(qt, || {
            format!("rollup cache get instant values: query={}, window={window}, step={}", traced_query(expr), ec.step)
        });
        let key = cache_key(TYPE_INSTANT_VALUES, expr, window, ec.step, &ec.cache_tag_filters);
        let tss = self.get_series_from_cache(&qt, &key).unwrap_or_default();
        if let Some(first) = tss.first() {
            assert_single_values(&tss);
            qt.printf(format_args!("found {} series for time={}", tss.len(), human(first.timestamps[0])));
        }
        qt.done();
        tss
    }

    pub fn put_instant_values(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64, tss: &mut [Timeseries]) {
        let qt = traced_child(qt, || {
            format!(
                "rollup cache put instant values: query={}, window={window}, step={}, series={}, time={}",
                traced_query(expr),
                ec.step,
                tss.len(),
                tss.first().map_or_else(String::new, |ts| human(ts.timestamps[0]))
            )
        });
        if tss.is_empty() {
            qt.printf(format_args!("do not cache empty series list"));
        } else {
            assert_single_values(tss);
            let key = cache_key(TYPE_INSTANT_VALUES, expr, window, ec.step, &ec.cache_tag_filters);
            self.put_series_to_cache(&qt, &key, ec.step, tss);
        }
        qt.done();
    }

    pub fn delete_instant_values(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64) {
        let key = cache_key(TYPE_INSTANT_VALUES, expr, window, ec.step, &ec.cache_tag_filters);
        if !self.put_series_to_cache(qt, &key, ec.step, &mut []) {
            panicf!("BUG: cannot store zero series to cache");
        }
        if qt.enabled() {
            qt.printf(format_args!(
                "rollup result cache delete instant values: query={}, window={window}, step={}",
                traced_query(expr),
                ec.step
            ));
        }
    }

    /// Returns the cached series covering `[ec.start ... new_start - ec.step]` and `new_start`.
    pub fn get_series(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64) -> (Vec<Timeseries>, i64) {
        let qt = traced_child(qt, || {
            format!(
                "rollup cache get series: query={}, timeRange={}, window={window}, step={}",
                traced_query(expr),
                ec.time_range_string(),
                ec.step
            )
        });
        let rv = self.lookup_series(&qt, ec, expr, window);
        qt.done();
        rv.unwrap_or_else(|| (Vec::new(), ec.start))
    }

    fn lookup_series(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64) -> Option<(Vec<Timeseries>, i64)> {
        let metainfo_key = cache_key(TYPE_SERIES, expr, window, ec.step, &ec.cache_tag_filters);
        let mut metainfo_buf = Vec::new();
        self.c.get(&mut metainfo_buf, &metainfo_key);
        if metainfo_buf.is_empty() {
            qt.printf(format_args!("nothing found"));
            return None;
        }
        let mut mi = unmarshal_metainfo(&metainfo_buf);
        let Some(key) = mi.get_best_key(ec.start, ec.end) else {
            qt.printf(format_args!("nothing found on the timeRange"));
            return None;
        };

        let mut result_key = Vec::new();
        key.marshal(&mut result_key);
        let Some(mut tss) = self.get_series_from_cache(qt, &result_key) else {
            mi.remove_key(key);
            metainfo_buf.clear();
            mi.marshal(&mut metainfo_buf);
            self.c.set(&metainfo_key, &metainfo_buf);
            return None;
        };

        // Extract the values for the matching timestamps.
        let timestamps = tss.first()?.timestamps.clone();
        let Some(i) = timestamps.iter().position(|&t| t >= ec.start) else {
            qt.printf(format_args!("no datapoints found in the cached series on the given timeRange"));
            return None;
        };
        if timestamps[i] != ec.start {
            qt.printf(format_args!("cached series don't cover the given timeRange"));
            return None;
        }
        let j = timestamps.iter().rposition(|&t| t <= ec.end).map_or(0, |j| j + 1);
        if j <= i {
            qt.printf(format_args!("no matching samples for the given timeRange"));
            return None;
        }

        if i > 0 || j < timestamps.len() {
            let sliced: Arc<[i64]> = Arc::from(&timestamps[i..j]);
            for ts in &mut tss {
                ts.values.truncate(j);
                ts.values.drain(..i);
                ts.timestamps = sliced.clone();
            }
        }
        let new_start = timestamps[j - 1] + ec.step;
        if qt.enabled() {
            qt.printf(format_args!(
                "return {} series on a timeRange=[{}..{}]",
                tss.len(),
                human(ec.start),
                human(new_start - ec.step)
            ));
        }
        Some((tss, new_start))
    }

    pub fn put_series(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64, tss: &mut [Timeseries]) {
        let qt = traced_child(qt, || {
            format!(
                "rollup cache put series: query={}, timeRange={}, step={}, window={window}, series={}",
                traced_query(expr),
                ec.time_range_string(),
                ec.step,
                tss.len()
            )
        });
        self.store_series(&qt, ec, expr, window, tss);
        qt.done();
    }

    fn store_series(&self, qt: &Tracer, ec: &EvalConfig, expr: &Expr, window: i64, tss: &mut [Timeseries]) {
        if tss.is_empty() {
            qt.printf(format_args!("do not cache empty series list"));
            return;
        }
        // Series with duplicate names cannot be merged later, so they aren't stored.
        if has_duplicate_series(tss) {
            qt.printf(format_args!("do not cache series with duplicate naming"));
            return;
        }

        // Remove the values after currentTime - step - cacheTimestampOffset, since they may
        // change later.
        let timestamps = tss[0].timestamps.clone();
        let deadline = clock::now_nanos() / 1_000_000 - ec.step - CACHE_TIMESTAMP_OFFSET.get().as_millis() as i64;
        let n = timestamps.iter().rposition(|&t| t <= deadline).map_or(0, |i| i + 1);
        if n == 0 {
            qt.printf(format_args!(
                "nothing to store in the cache, since all the points have timestamps bigger than {deadline}"
            ));
            return;
        }
        let (start, end) = (timestamps[0], timestamps[n - 1]);

        let metainfo_key = cache_key(TYPE_SERIES, expr, window, ec.step, &ec.cache_tag_filters);
        let mut metainfo_buf = Vec::new();
        self.c.get(&mut metainfo_buf, &metainfo_key);
        let mut mi = if metainfo_buf.is_empty() { Metainfo::default() } else { unmarshal_metainfo(&metainfo_buf) };
        if mi.covers_time_range(start, end) {
            if qt.enabled() {
                qt.printf(format_args!(
                    "series on the given timeRange=[{}..{}] already exist in the cache",
                    human(start),
                    human(end)
                ));
            }
            return;
        }

        let key = Key {
            prefix: KEY_PREFIX.load(Ordering::Relaxed),
            suffix: KEY_SUFFIX.fetch_add(1, Ordering::Relaxed).wrapping_add(1),
        };
        let mut result_key = Vec::new();
        key.marshal(&mut result_key);
        let stored = if n < timestamps.len() {
            let head_timestamps: Arc<[i64]> = Arc::from(&timestamps[..n]);
            let mut head: Vec<Timeseries> = tss
                .iter()
                .map(|ts| Timeseries {
                    metric_name: ts.metric_name.clone(),
                    values: ts.values[..n].to_vec(),
                    timestamps: head_timestamps.clone(),
                })
                .collect();
            self.put_series_to_cache(qt, &result_key, ec.step, &mut head)
        } else {
            self.put_series_to_cache(qt, &result_key, ec.step, tss)
        };
        if !stored {
            return;
        }

        mi.add_key(key, start, end);
        metainfo_buf.clear();
        mi.marshal(&mut metainfo_buf);
        self.c.set(&metainfo_key, &metainfo_buf);
    }

    fn get_series_from_cache(&self, qt: &Tracer, key: &[u8]) -> Option<Vec<Timeseries>> {
        let mut compressed = Vec::new();
        self.c.get_big(&mut compressed, key);
        if compressed.is_empty() {
            qt.printf(format_args!("nothing found in the cache"));
            return None;
        }
        qt.printf(format_args!("load compressed entry from cache with size {} bytes", compressed.len()));
        let mut result = Vec::new();
        if let Err(err) = decompress_zstd(&mut result, &compressed) {
            panicf!(
                "BUG: cannot decompress resultBuf from rollupResultCache: {}; it looks like it was improperly saved",
                format_args!("{err:#}")
            );
        }
        qt.printf(format_args!("unpack the entry into {} bytes", result.len()));
        match unmarshal_timeseries_fast(&result) {
            Ok(tss) => {
                qt.printf(format_args!("unmarshal {} series", tss.len()));
                Some(tss)
            }
            Err(err) => panicf!(
                "BUG: cannot unmarshal timeseries from rollupResultCache: {}; it looks like it was improperly saved",
                format_args!("{err:#}")
            ),
        }
    }

    fn put_series_to_cache(&self, qt: &Tracer, key: &[u8], step: i64, tss: &mut [Timeseries]) -> bool {
        let max_size = rollup_result_cache_size() / 4;
        let mut result = Vec::new();
        marshal_timeseries_fast(&mut result, tss, max_size, step);
        if result.is_empty() {
            TOO_BIG_ROLLUP_RESULTS.inc();
            qt.printf(format_args!(
                "cannot store {} series in the cache, since they would occupy more than {max_size} bytes",
                tss.len()
            ));
            return false;
        }
        qt.printf(format_args!("marshal {} series into {} bytes", tss.len(), result.len()));
        let mut compressed = Vec::new();
        compress_zstd_level(&mut compressed, &result, 1);
        qt.printf(format_args!("compress {} bytes into {} bytes", result.len(), compressed.len()));
        self.c.set_big(key, &compressed);
        qt.printf(format_args!("store {} bytes in the cache", compressed.len()));
        true
    }
}

fn unmarshal_metainfo(src: &[u8]) -> Metainfo {
    match Metainfo::unmarshal(src) {
        Ok(mi) => mi,
        Err(err) => panicf!(
            "BUG: cannot unmarshal rollupResultCacheMetainfo: {}; it looks like it was improperly saved",
            format_args!("{err:#}")
        ),
    }
}

fn assert_single_values(tss: &[Timeseries]) {
    for ts in tss {
        if ts.values.len() != 1 || ts.timestamps.len() != 1 {
            panicf!(
                "BUG: instant series must contain a single value; got {} values and {} timestamps",
                ts.values.len(),
                ts.timestamps.len()
            );
        }
    }
}
