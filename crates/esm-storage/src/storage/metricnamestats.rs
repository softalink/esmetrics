//! `lib/storage/metricnamestats`: an in-memory tracker of ingest and query requests for metric names.
//!
//! The main purpose of this tracker is to provide insights about metrics that have never been queried.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use anyhow::{Context, Result};
use esm_fs::fs;
use esm_runtime::{clock, errorf, infof, panicf};
use esm_util::{fasttime, regexutil};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh64::Xxh64Builder;

mod stats_result;

pub use stats_result::{StatRecord, StatsResult};

/// The approximate in-memory overhead per item: statKey + statItem + key-value in the map. The same as in Go.
const STORE_OVERHEAD: u64 = 24 + 16 + 24;

/// Account and project ids.
type Tenant = (u32, u32);

#[derive(Default)]
struct StatItem {
    requests_count: AtomicU64,
    last_request_ts: AtomicU64,
}

type Items = HashMap<Box<[u8]>, StatItem, Xxh64Builder>;

/// Tracks ingest and query requests for metric names and collects statistics.
pub struct Tracker {
    max_size_bytes: u64,
    cache_path: PathBuf,
    creation_ts: AtomicU64,
    current_size_bytes: AtomicU64,
    current_items_count: AtomicU64,
    store: RwLock<HashMap<Tenant, Items>>,
    /// Overrides the current timestamp if it isn't zero.
    #[cfg(test)]
    test_ts: AtomicU64,
}

/// The format of records in the file. It is the same as in Go.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RecordForStore {
    #[serde(rename = "AccountID")]
    account_id: u32,
    #[serde(rename = "ProjectID")]
    project_id: u32,
    metric_name: String,
    requests_count: u64,
    last_request_ts: u64,
}

/// Metrics to report.
#[derive(Clone, Debug, Default)]
pub struct TrackerMetrics {
    pub current_size_bytes: u64,
    pub current_items_count: u64,
    pub max_size_bytes: u64,
}

impl Tracker {
    fn new(cache_path: &Path, max_size_bytes: u64) -> Self {
        Self {
            max_size_bytes,
            cache_path: cache_path.to_owned(),
            creation_ts: AtomicU64::new(fasttime::unix_timestamp()),
            current_size_bytes: AtomicU64::new(0),
            current_items_count: AtomicU64::new(0),
            store: RwLock::default(),
            #[cfg(test)]
            test_ts: AtomicU64::new(0),
        }
    }

    /// Loads the tracker from the given on-disk path.
    pub fn must_load_from(load_path: &Path, max_size_bytes: u64) -> Self {
        Self::load_from(load_path, max_size_bytes).unwrap_or_else(|e| {
            // Just log the error and return empty object as other caches do.
            errorf!(
                "metric names stats tracker file at path {} is invalid: {:#}; init new metric names stats tracker",
                load_path.display(),
                e
            );
            Self::new(load_path, max_size_bytes)
        })
    }

    fn load_from(load_path: &Path, max_size_bytes: u64) -> Result<Self> {
        let mt = Self::new(load_path, max_size_bytes);
        if !fs::is_path_exist(load_path) {
            // Fast path - nothing to load.
            return Ok(mt);
        }
        let data =
            std::fs::read(load_path).with_context(|| format!("cannot read stats tracker state from {load_path:?}"))?;
        let mut json = Vec::new();
        GzDecoder::new(&data[..]).read_to_end(&mut json).context("cannot decompress gzip data")?;
        if json.iter().all(u8::is_ascii_whitespace) {
            return Ok(mt);
        }

        let mut de = serde_json::Deserializer::from_slice(&json);
        let stored_max_size_bytes = u64::deserialize(&mut de).context("cannot parse maxSizeBytes")?;
        if stored_max_size_bytes > max_size_bytes {
            infof!(
                "resetting tracker state due to changed maxSizeBytes from {} to {}",
                stored_max_size_bytes,
                max_size_bytes
            );
            return Ok(mt);
        }
        mt.creation_ts.store(u64::deserialize(&mut de).context("cannot parse creation timestamp")?, Relaxed);
        let (mut count, mut size) = (0, 0);
        let mut store = mt.store.write();
        for r in de.into_iter::<RecordForStore>() {
            let r = r.context("cannot parse state record")?;
            size += r.metric_name.len() as u64 + STORE_OVERHEAD;
            count += 1;
            let item = StatItem {
                requests_count: AtomicU64::new(r.requests_count),
                last_request_ts: AtomicU64::new(r.last_request_ts),
            };
            store
                .entry((r.account_id, r.project_id))
                .or_default()
                .insert(r.metric_name.into_bytes().into_boxed_slice(), item);
        }
        drop(store);
        mt.current_size_bytes.store(size, Relaxed);
        mt.current_items_count.store(count, Relaxed);
        infof!("loaded state from disk, records: {}, total size: {}", count, size);
        Ok(mt)
    }

    /// Saves the state on disk.
    pub fn must_close(&self) {
        self.must_save(&self.store.read());
    }

    fn must_save(&self, store: &HashMap<Tenant, Items>) {
        let start_time = clock::monotonic_nanos();
        infof!("saving metric name usage stats to {}", self.cache_path.display());

        let data = self.marshal(store).unwrap_or_else(|e| panicf!("BUG: cannot save encoded state: {e:#}"));
        // Create the parent directory if it doesn't exist in the same manner as other caches doing
        if let Some(dir) = self.cache_path.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            panicf!("FATAL: cannot create dir {dir:?}: {e}");
        }
        fs::must_write_atomic(&self.cache_path, &data, true);

        infof!(
            "metric name usage stats has been successfully saved to {} in {:.3} seconds; entriesCount: {}, sizeBytes: {}",
            self.cache_path.display(),
            (clock::monotonic_nanos() - start_time) as f64 / 1e9,
            self.current_items_count.load(Relaxed),
            self.current_size_bytes.load(Relaxed)
        );
    }

    fn marshal(&self, store: &HashMap<Tenant, Items>) -> Result<Vec<u8>> {
        let mut w = GzEncoder::new(Vec::new(), Compression::default());
        writeln!(w, "{}\n{}", self.max_size_bytes, self.creation_ts.load(Relaxed))?;
        for (&(account_id, project_id), items) in store {
            for (metric_name, item) in items {
                let r = RecordForStore {
                    account_id,
                    project_id,
                    metric_name: String::from_utf8_lossy(metric_name).into_owned(),
                    requests_count: item.requests_count.load(Relaxed),
                    last_request_ts: item.last_request_ts.load(Relaxed),
                };
                serde_json::to_writer(&mut w, &r)?;
                w.write_all(b"\n")?;
            }
        }
        Ok(w.finish()?)
    }

    pub fn update_metrics(&self, dst: &mut TrackerMetrics) {
        dst.current_size_bytes = self.current_size_bytes.load(Relaxed);
        dst.current_items_count = self.current_items_count.load(Relaxed);
        dst.max_size_bytes = self.max_size_bytes;
    }

    /// Returns true if there are no records.
    pub fn is_empty(&self) -> bool {
        self.current_items_count.load(Relaxed) == 0
    }

    /// Cleans stats, saves the state and calls `on_reset` while the tracker is locked.
    pub fn reset(&self, on_reset: impl FnOnce()) {
        infof!("resetting metric names tracker state");
        let mut store = self.store.write();
        *store = HashMap::new();
        self.current_size_bytes.store(0, Relaxed);
        self.current_items_count.store(0, Relaxed);
        self.creation_ts.store(self.get_current_ts(), Relaxed);
        self.must_save(&store);
        on_reset();
    }

    fn get_current_ts(&self) -> u64 {
        #[cfg(test)]
        if self.test_ts.load(Relaxed) != 0 {
            return self.test_ts.load(Relaxed);
        }
        fasttime::unix_timestamp()
    }

    /// Tracks metric name ingestion.
    pub fn register_ingest_request(&self, account_id: u32, project_id: u32, metric_name: &[u8]) {
        if self.current_size_bytes.load(Relaxed) > self.max_size_bytes {
            return;
        }
        let tenant = (account_id, project_id);
        if self.store.read().get(&tenant).is_some_and(|items| items.contains_key(metric_name)) {
            return;
        }

        let mut store = self.store.write();
        let items = store.entry(tenant).or_default();
        if items.contains_key(metric_name) {
            // The name has been registered by a concurrent thread.
            return;
        }
        items.insert(metric_name.into(), StatItem::default());
        drop(store);
        self.current_size_bytes.fetch_add(metric_name.len() as u64 + STORE_OVERHEAD, Relaxed);
        self.current_items_count.fetch_add(1, Relaxed);
    }

    /// Tracks metric name at query request.
    pub fn register_query_request(&self, account_id: u32, project_id: u32, metric_name: &[u8]) {
        if let Some(item) = self.store.read().get(&(account_id, project_id)).and_then(|items| items.get(metric_name)) {
            item.last_request_ts.store(self.get_current_ts(), Relaxed);
            item.requests_count.fetch_add(1, Relaxed);
        }
    }

    /// Returns up to `limit` stats records for the given tenant.
    ///
    /// Only metrics with up to `le` requests are returned if it is set, and only metrics matching
    /// `match_pattern` regexp if it is non-empty. The regexp must be valid.
    pub fn get_stats_for_tenant(
        &self,
        account_id: u32,
        project_id: u32,
        limit: usize,
        le: Option<u64>,
        match_pattern: &str,
    ) -> StatsResult {
        self.get_stats_ext(Some((account_id, project_id)), limit, le, match_pattern)
    }

    /// Like [`Self::get_stats_for_tenant`], for all the tenants.
    ///
    /// [`StatsResult::deduplicate_merge_records`] must be called on the result if there are multiple tenants.
    pub fn get_stats(&self, limit: usize, le: Option<u64>, match_pattern: &str) -> StatsResult {
        self.get_stats_ext(None, limit, le, match_pattern)
    }

    fn get_stats_ext(&self, tenant: Option<Tenant>, limit: usize, le: Option<u64>, match_pattern: &str) -> StatsResult {
        let re = (!match_pattern.is_empty()).then(|| {
            regexutil::compile(match_pattern)
                .unwrap_or_else(|e| panicf!("BUG: expected valid regex={match_pattern:?}: {e:#}"))
        });
        let store = self.store.read();
        let records = store
            .iter()
            .filter(|(t, _)| tenant.is_none_or(|tenant| **t == tenant))
            .flat_map(|(_, items)| items)
            .filter(|(metric_name, item)| {
                le.is_none_or(|le| item.requests_count.load(Relaxed) <= le)
                    && re.as_ref().is_none_or(|re| re.is_match(metric_name))
            })
            .take(limit)
            .map(|(metric_name, item)| StatRecord::new(metric_name, item))
            .collect();
        let mut result = StatsResult {
            collected_since_ts: self.creation_ts.load(Relaxed),
            total_records: self.current_items_count.load(Relaxed),
            max_size_bytes: self.max_size_bytes,
            current_size_bytes: self.current_size_bytes.load(Relaxed),
            records,
        };
        drop(store);
        result.sort_by_metric_name();
        result
    }

    /// Returns stats records for the given metric names and tenant.
    pub fn get_stat_records_for_names<S: AsRef<[u8]>>(
        &self,
        account_id: u32,
        project_id: u32,
        metric_names: &[S],
    ) -> Vec<StatRecord> {
        let store = self.store.read();
        let Some(items) = store.get(&(account_id, project_id)) else {
            return Vec::new();
        };
        let names = metric_names.iter().map(AsRef::as_ref);
        names.filter_map(|name| items.get(name).map(|item| StatRecord::new(name, item))).collect()
    }
}

#[cfg(test)]
mod tests;
