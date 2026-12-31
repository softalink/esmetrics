//! `app/vmagent/remotewrite`: processing of the received data and sending it to `-remoteWrite.url`.
mod auth;
mod client;
mod ctx;
mod flags;
mod obfuscate;
mod pendingseries;
mod push;
mod relabel;
mod shard;
mod streamaggr;
mod workers;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use esm_fs::fs;
use esm_http::url::Url;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics;
use esm_runtime::{appmetrics, fatalf, flagutil, infof, procutil, redact, warnf};
use esm_streamaggr::Deduplicator;
use esm_util::bloomfilter::Limiter;
use parking_lot::{Mutex, RwLock};

use ctx::RemoteWriteCtx;
use flags::*;
use relabel::{RelabelConfigs, Reloader};
use shard::Sharder;
use streamaggr::StreamAggr;

pub use push::{
    push_drop_samples_on_failure, queue_full_http_retry_error, start_ingestion_rate_limiter,
    stop_ingestion_rate_limiter, try_push,
};
pub use relabel::check_relabel_configs;
pub use streamaggr::check_stream_aggr_configs;

const PERSISTENT_QUEUE_DIRNAME: &str = "persistent-queue";

/// What [`init`] creates and [`stop`] destroys.
struct State {
    rwctxs: Vec<RemoteWriteCtx>,
    /// Set for `-remoteWrite.shardByURL`.
    sharder: Option<Sharder>,
    relabel_configs: RwLock<Arc<RelabelConfigs>>,
    stream_aggr: StreamAggr,
    deduplicator: Option<Deduplicator>,
    hourly_series_limiter: Option<Arc<Limiter>>,
    daily_series_limiter: Option<Arc<Limiter>>,
    /// Whether at least one `-remoteWrite.url` has `-remoteWrite.disableOnDiskQueue`.
    is_any_on_disk_queue_disabled: bool,
    drop_samples_on_failure: bool,
}

static STATE: RwLock<Option<Arc<State>>> = RwLock::new(None);
/// Dropping the sender stops the thread.
static CONFIG_RELOADER: Mutex<Option<(Sender<()>, JoinHandle<()>)>> = Mutex::new(None);

fn state() -> Option<Arc<State>> {
    STATE.read().clone()
}

/// Whether `-enableMultitenantHandlers` is set.
pub fn is_multitenancy_enabled() -> bool {
    *ENABLE_MULTITENANT_HANDLERS.get()
}

/// Hides the values of the flags which may hold credentials. Call it after parsing the flags and
/// before initializing the logger.
pub fn init_secret_flags() {
    register_secret_flags(*SHOW_REMOTE_WRITE_URL.get());
}

fn register_secret_flags(show_remote_write_url: bool) {
    if !show_remote_write_url {
        flagutil::register_secret_flag("remoteWrite.url");
    }
    flagutil::register_secret_flag("remoteWrite.proxyURL");
    // This can contain auth headers such as Authorization and API keys.
    flagutil::register_secret_flag("remoteWrite.headers");
}

/// The `-remoteWrite.url` at `idx` as it may be shown in logs, metrics and on status pages. Its
/// credentials are hidden even with `-remoteWrite.showURL`.
fn shown_remote_write_url(idx: usize) -> String {
    match REMOTE_WRITE_URLS.get().get(idx) {
        Some(url) if *SHOW_REMOTE_WRITE_URL.get() => format!("{}:{}", idx + 1, redact::url(url)),
        _ => format!("{}:secret-url", idx + 1),
    }
}

fn tmp_data_path() -> &'static Path {
    Path::new(TMP_DATA_PATH.get())
}

fn queues_dir() -> PathBuf {
    tmp_data_path().join(PERSISTENT_QUEUE_DIRNAME)
}

/// `-remoteWrite.relabelConfig` contents
pub fn relabel_config_data() -> Vec<u8> {
    state().map(|s| s.relabel_configs.read().global_data().to_vec()).unwrap_or_default()
}

/// `-remoteWrite.urlRelabelConfig` contents for all the URLs as a YAML document
pub fn url_relabel_config_data() -> String {
    state().map(|s| s.relabel_configs.read().url_data_document()).unwrap_or_default()
}

/// `-remoteWrite.urlRelabelConfig` contents for each URL
pub fn url_relabel_configs() -> Vec<String> {
    state().map(|s| s.relabel_configs.read().url_data()).unwrap_or_default()
}

/// Starts a limiter of the number of series with its metrics, if `max_series` isn't 0.
fn new_series_limiter(period: &str, max_series: i64, interval: Duration) -> Option<Arc<Limiter>> {
    // -1 enables tracking of the number of series without a limit.
    let max_series = if max_series == -1 { i64::from(i32::MAX) } else { max_series.min(i32::MAX.into()) };
    let max_series = usize::try_from(max_series).ok().filter(|&n| n > 0)?;
    let limiter = Arc::new(Limiter::new(max_series, interval));
    let gauge = |name: &str, f: fn(&Limiter) -> usize| {
        let limiter = Arc::clone(&limiter);
        metrics::new_gauge(&format!("vmagent_{period}_series_limit_{name}"), move || f(&limiter) as f64);
    };
    gauge("max_series", Limiter::max_items);
    gauge("current_series", Limiter::current_items);
    Some(limiter)
}

fn check_flags() {
    let urls_count = REMOTE_WRITE_URLS.get().len();
    if urls_count == 0 {
        fatalf!("at least one `-remoteWrite.url` command-line flag must be set");
    }
    let is_sharding = *SHARD_BY_URL.get();
    if is_sharding && DISABLE_ON_DISK_QUEUE.get().windows(2).any(|w| w[0] != w[1]) {
        fatalf!(
            "all -remoteWrite.url targets must have the same -remoteWrite.disableOnDiskQueue setting when -remoteWrite.shardByURL is enabled; either enable or disable -remoteWrite.disableOnDiskQueue for all targets"
        );
    }
    if !SHARD_BY_URL_LABELS.get().is_empty() && !SHARD_BY_URL_IGNORE_LABELS.get().is_empty() {
        fatalf!(
            "-remoteWrite.shardByURL.labels and -remoteWrite.shardByURL.ignoreLabels cannot be set simultaneously; see https://docs.victoriametrics.com/victoriametrics/vmagent/#sharding-among-remote-storages"
        );
    }
    let queue_paths_count = REMOTE_WRITE_QUEUE_PATHS.get().len();
    if queue_paths_count > 0 && queue_paths_count != urls_count {
        fatalf!(
            "-remoteWrite.queuePath must be set for each -remoteWrite.url, got {} queue paths and {} urls",
            queue_paths_count,
            urls_count
        );
    }
    if is_sharding && ENABLE_MDX.get().contains(&true) {
        fatalf!("-remoteWrite.mdx.enable and -remoteWrite.shardByURL cannot be set to true simultaneously.");
    }
}

/// The text of `e` with `redacted_url` replaced. The latter lacks only the credentials, but
/// `-remoteWrite.url` is a secret flag, and paths may hold keys too.
fn error_with_sanitized_url(e: &anyhow::Error, redacted_url: &str, sanitized_url: &str) -> String {
    format!("{e:#}").replace(&format!("{redacted_url:?}"), &Quoted(sanitized_url).to_string())
}

fn parse_remote_write_url(raw_url: &str, sanitized_url: &str) -> Result<Url, String> {
    Url::parse(raw_url).map_err(|e| error_with_sanitized_url(&e, &redact::url(raw_url), sanitized_url))
}

fn new_rwctxs() -> Vec<RemoteWriteCtx> {
    if client::is_retry_max_time_set() {
        warnf!("-remoteWrite.retryMaxTime is deprecated; use -remoteWrite.retryMaxInterval instead");
    }
    let labels_global = relabel::labels_global();
    let new_rwctx = |(idx, raw_url): (usize, &String)| {
        let sanitized_url = shown_remote_write_url(idx);
        let url = parse_remote_write_url(raw_url, &sanitized_url)
            .unwrap_or_else(|e| fatalf!("invalid -remoteWrite.url={}: {}", Quoted(&sanitized_url), e));
        RemoteWriteCtx::new(idx, &url, &sanitized_url, &labels_global)
    };
    let rwctxs = REMOTE_WRITE_URLS.get().iter().enumerate().map(new_rwctx).collect();
    let tmp_data_path = TMP_DATA_PATH.get();
    fs::must_mkdir_if_not_exist(tmp_data_path);
    fs::register_path_fs_metrics(tmp_data_path);
    for queue_path in REMOTE_WRITE_QUEUE_PATHS.get().iter() {
        fs::register_path_fs_metrics(queue_path);
    }
    rwctxs
}

fn new_sharder() -> Option<Sharder> {
    if !*SHARD_BY_URL.get() {
        return None;
    }
    let nodes: Vec<String> =
        REMOTE_WRITE_URLS.get().iter().enumerate().map(|(i, url)| format!("{}:{url}", i + 1)).collect();
    let replicas = usize::try_from(*SHARD_BY_URL_REPLICAS.get()).unwrap_or(0).max(1);
    let (labels, ignore_labels) = (SHARD_BY_URL_LABELS.get(), SHARD_BY_URL_IGNORE_LABELS.get());
    Some(Sharder::new(&nodes, labels.to_vec(), ignore_labels.to_vec(), replicas))
}

/// Starts sending of the data to `-remoteWrite.url`. Call it after parsing the flags, and [`stop`] for
/// graceful shutdown.
pub fn init() {
    check_flags();
    let day = Duration::from_secs(24 * 3600);
    let hourly_series_limiter = new_series_limiter("hourly", *MAX_HOURLY_SERIES.get(), day / 24);
    let daily_series_limiter = new_series_limiter("daily", *MAX_DAILY_SERIES.get(), day);

    // Register the SIGHUP handler before loading the configs, so that a signal arriving during this isn't lost.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1240
    let sighup = procutil::new_sighup_chan();
    let relabel_configs =
        RelabelConfigs::load().unwrap_or_else(|e| fatalf!("cannot initialize relabel configs: {:#}", e));
    let reloader = Reloader::new();
    let (stream_aggr, deduplicator) = streamaggr::new_global(Arc::new(push::push_aggregated));

    let rwctxs = new_rwctxs();
    appmetrics::must_create_unclean_shutdown_marker(tmp_data_path());

    let is_any_on_disk_queue_disabled = DISABLE_ON_DISK_QUEUE.get().contains(&true);
    let state = Arc::new(State {
        // With several URLs a retry would send duplicates to those which have taken the data. So it is
        // better to drop the data for the blocked ones.
        drop_samples_on_failure: *DROP_SAMPLES_ON_OVERLOAD.get() || (is_any_on_disk_queue_disabled && rwctxs.len() > 1),
        rwctxs,
        sharder: new_sharder(),
        relabel_configs: RwLock::new(Arc::new(relabel_configs)),
        stream_aggr,
        deduplicator,
        hourly_series_limiter,
        daily_series_limiter,
        is_any_on_disk_queue_disabled,
    });
    state.drop_dangling_queues();
    *STATE.write() = Some(Arc::clone(&state));

    let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
    let thread = std::thread::Builder::new().name("rw-config-reload".to_owned()).spawn(move || {
        loop {
            crossbeam_channel::select! {
                recv(sighup) -> signal => if signal.is_err() { return },
                recv(stopped) -> _ => return,
            }
            state.reload_configs(&reloader);
        }
    });
    match thread {
        Ok(thread) => *CONFIG_RELOADER.lock() = Some((stop, thread)),
        Err(e) => fatalf!("cannot start the reloader of remote write configs: {}", e),
    }
}

/// Stops sending. Nobody may push data during and after the call.
pub fn stop() {
    if let Some((stop, thread)) = CONFIG_RELOADER.lock().take() {
        drop(stop);
        let _ = thread.join();
    }
    let Some(state) = state() else { return };
    // The aggregators push their last results through the state.
    state.stream_aggr.must_stop();
    if let Some(d) = &state.deduplicator {
        d.must_stop();
    }
    *STATE.write() = None;
    for rwctx in &state.rwctxs {
        rwctx.must_stop();
    }
    appmetrics::must_remove_unclean_shutdown_marker(tmp_data_path());
}

impl State {
    fn reload_configs(&self, reloader: &Reloader) {
        if let Some(rcs) = reloader.reload() {
            *self.relabel_configs.write() = Arc::new(rcs);
        }
        self.stream_aggr.reload();
        for rwctx in &self.rwctxs {
            rwctx.stream_aggr.reload();
        }
    }

    /// Removes the queues of the URLs which aren't configured any more.
    ///
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4014> and
    /// <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/6140>
    fn drop_dangling_queues(&self) {
        if *KEEP_DANGLING_QUEUES.get() || !REMOTE_WRITE_QUEUE_PATHS.get().is_empty() {
            return;
        }
        let existing_queues: Vec<String> = self.rwctxs.iter().map(|rwctx| rwctx.sink.fq.dirname()).collect();
        let mut removed = 0;
        for entry in fs::must_read_dir(queues_dir()) {
            let dirname = entry.file_name().to_string_lossy().into_owned();
            if !existing_queues.contains(&dirname) {
                infof!("removing dangling queue {}", Quoted(&dirname));
                fs::must_remove_dir(entry.path());
                removed += 1;
            }
        }
        if removed > 0 {
            infof!(
                "removed {} dangling queues from {}, active queues: {}",
                removed,
                Quoted(TMP_DATA_PATH.get()),
                self.rwctxs.len()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_errors_hide_the_url() {
        let f = |url: &str, want: &str| assert_eq!(parse_remote_write_url(url, "1:secret-url").unwrap_err(), want);
        f("http://user:pass@h:foo/some-key?a=b", r#"parse "1:secret-url": invalid URL"#);
        f(":foo//some-key", r#"parse "1:secret-url": missing protocol scheme"#);
        assert!(parse_remote_write_url("http://h/some-key", "1:secret-url").is_ok());
    }

    #[test]
    fn init_secret_flags() {
        flagutil::unregister_all_secret_flags();
        register_secret_flags(false);
        assert!(flagutil::is_secret_flag("remotewrite.url"));
        assert!(flagutil::is_secret_flag("remotewrite.headers"));
        assert!(flagutil::is_secret_flag("remotewrite.proxyurl"));

        flagutil::unregister_all_secret_flags();
        register_secret_flags(true);
        assert!(!flagutil::is_secret_flag("remotewrite.url"), "it must remain visible with -remoteWrite.showURL");
        assert!(flagutil::is_secret_flag("remotewrite.headers"));
        assert!(flagutil::is_secret_flag("remotewrite.proxyurl"));
        flagutil::unregister_all_secret_flags();
    }
}
