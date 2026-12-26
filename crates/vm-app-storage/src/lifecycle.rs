//! `main.go`: opening and closing the storage.
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};
use vm_fs::fs;
use vm_runtime::flagutil::{Bytes, FlagValue};
use vm_runtime::gofmt::{Quoted, format_duration};
use vm_runtime::metrics::{self, Set};
use vm_runtime::{clock, fatalf, infof, panicf};
use vm_storage::storage::{self as storage_mod, Metrics, OpenOptions, Storage};

use crate::flags::*;
use crate::metrics::{max_daily_series, max_hourly_series, write_storage_metrics};
use crate::vmstorage::{ResetCacheFn, VMStorage};
use crate::with_tenant_id::VMStorageWithTenantID;

/// What the server for `-vmselectAddr` needs.
pub struct VmselectServerOptions {
    /// The value of `-vmselectAddr`.
    pub addr: String,
    /// The API to serve.
    pub api: VMStorageWithTenantID,
    /// The value of `-rpc.disableCompression`.
    pub disable_response_compression: bool,
}

/// Stops the server. It mustn't use the API after the return.
pub type StopVmselectServer = Box<dyn FnOnce() + Send>;

/// Starts the server of `lib/vmselectapi`, which is owned by the select layer.
pub type StartVmselectServer = Box<dyn FnOnce(VmselectServerOptions) -> anyhow::Result<StopVmselectServer>>;

/// The arguments of [`init`].
pub struct InitOptions {
    /// `-search.maxConcurrentRequests`.
    pub vmselect_max_concurrent_requests: isize,
    pub reset_cache_if_needed: ResetCacheFn,
    /// Required if `-vmselectAddr` is set.
    pub start_vmselect_server: Option<StartVmselectServer>,
}

struct Instance {
    vms: Arc<VMStorage>,
    metrics: Arc<Set>,
}

static INSTANCE: RwLock<Option<Instance>> = RwLock::new(None);
static VMSELECT_SERVER: Mutex<Option<StopVmselectServer>> = Mutex::new(None);

/// The storage opened by [`init`]. Calls of its methods after [`stop`] block forever.
pub fn storage() -> Arc<VMStorage> {
    match &*INSTANCE.read() {
        Some(instance) => Arc::clone(&instance.vms),
        None => panicf!("BUG: the storage isn't initialized"),
    }
}

/// Makes the recently added data visible to search. It is for debugging and tests only.
pub fn debug_flush() {
    storage().debug_flush();
}

/// The size for a cache; 0 means the default one.
fn size(b: &Bytes) -> usize {
    usize::try_from(b.n).unwrap_or(0)
}

fn set_storage_options() {
    storage_mod::dedup::set_dedup_interval(*MIN_SCRAPE_INTERVAL.get());
    storage_mod::partition::set_data_flush_interval(*INMEMORY_DATA_FLUSH_INTERVAL.get());
    storage_mod::tsdb::legacy_set_retention_timezone_offset(RETENTION_TIMEZONE_OFFSET.get().as_secs_i64());
    storage_mod::tsdb::set_free_disk_space_limit(MIN_FREE_DISK_SPACE_BYTES.get().n as u64);
    storage_mod::tsdb::set_tsid_cache_size(size(CACHE_SIZE_STORAGE_TSID.get()));
    storage_mod::index_db::set_tag_filters_cache_size(size(CACHE_SIZE_INDEXDB_TAG_FILTERS.get()));
    let final_dedup_interval = *FINAL_DEDUP_SCHEDULE_INTERVAL.get();
    if final_dedup_interval < Duration::from_secs(3600) {
        fatalf!(
            "-storage.finalDedupScheduleCheckInterval cannot be smaller than 1 hour; got {}",
            format_duration(final_dedup_interval)
        );
    }
    storage_mod::table::set_final_dedup_schedule_interval(final_dedup_interval);
    storage_mod::tsdb::set_metric_names_stats_cache_size(size(CACHE_SIZE_METRIC_NAMES_STATS.get()));
    storage_mod::tsdb::set_metric_name_cache_size(size(CACHE_SIZE_STORAGE_METRIC_NAME.get()));
    storage_mod::tsdb::set_metadata_storage_size(size(METADATA_STORAGE_SIZE.get()));
    vm_mergeset::set_index_blocks_cache_size(size(CACHE_SIZE_INDEXDB_INDEX_BLOCKS.get()));
    vm_mergeset::set_data_blocks_cache_size(size(CACHE_SIZE_INDEXDB_DATA_BLOCKS.get()));
    vm_mergeset::set_data_blocks_sparse_cache_size(size(CACHE_SIZE_INDEXDB_DATA_BLOCKS_SPARSE.get()));
}

fn open_options() -> OpenOptions {
    let retention = RETENTION_PERIOD.get();
    if retention.milliseconds() < 24 * 3600 * 1000 {
        fatalf!(
            "-retentionPeriod cannot be smaller than a day; got {}. \
             See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#retention",
            retention.to_flag_string()
        );
    }
    let future_retention = FUTURE_RETENTION.get();
    if future_retention.milliseconds() < 2 * 24 * 3600 * 1000 {
        fatalf!(
            "-futureRetention cannot be smaller than 2 days; got {}. \
             See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#retention",
            future_retention.to_flag_string()
        );
    }
    let idb_prefill_start = *IDB_PREFILL_START.get();
    if idb_prefill_start > Duration::from_secs(23 * 3600) {
        panicf!("-storage.idbPrefillStart cannot exceed 23 hours; got {}", format_duration(idb_prefill_start));
    }
    OpenOptions {
        retention: retention.duration(),
        future_retention: future_retention.duration(),
        max_backfill_age: MAX_BACKFILL_AGE.get().duration(),
        deny_queries_outside_retention: *DENY_QUERIES_OUTSIDE_RETENTION.get(),
        max_hourly_series: max_hourly_series(),
        max_daily_series: max_daily_series(),
        disable_per_day_index: *DISABLE_PER_DAY_INDEX.get(),
        track_metric_names_stats: *TRACK_METRIC_NAMES_STATS.get(),
        idb_prefill_start,
        log_new_series: *LOG_NEW_SERIES.get(),
    }
}

fn elapsed_secs(start: i64) -> f64 {
    (clock::monotonic_nanos() - start) as f64 / 1e9
}

/// Opens the storage at `-storageDataPath`, and starts the server for `-vmselectAddr`.
pub fn init(opts: InitOptions) {
    set_storage_options();
    let open_options = open_options();
    let path = data_path();
    fs::register_path_fs_metrics(path);
    infof!("opening storage at {} with -retentionPeriod={}", Quoted(path), RETENTION_PERIOD.get().to_flag_string());
    let start = clock::monotonic_nanos();
    let strg = Storage::must_open(path, open_options);
    let vms =
        Arc::new(VMStorage::new(Arc::clone(&strg), opts.vmselect_max_concurrent_requests, opts.reset_cache_if_needed));

    let mut m = Metrics::default();
    strg.update_metrics(&mut m);
    let tm = &m.table_metrics.total;
    infof!(
        "successfully opened storage {} in {:.3} seconds; partsCount: {}; blocksCount: {}; rowsCount: {}; sizeBytes: {}",
        Quoted(path),
        elapsed_secs(start),
        tm.small_parts_count + tm.big_parts_count,
        tm.small_blocks_count + tm.big_blocks_count,
        tm.small_rows_count + tm.big_rows_count,
        tm.small_size_bytes + tm.big_size_bytes
    );

    let set = Arc::new(Set::new());
    let writer_vms = Arc::clone(&vms);
    set.register_metrics_writer(move |out| write_storage_metrics(&writer_vms, out));
    metrics::register_set(&set);

    let addr = vmselect_addr();
    if !addr.is_empty() {
        let server = match opts.start_vmselect_server {
            Some(start_server) => start_server(VmselectServerOptions {
                addr: addr.to_owned(),
                api: VMStorageWithTenantID::new(Arc::clone(&vms)),
                disable_response_compression: rpc_disable_compression(),
            }),
            None => Err(anyhow::anyhow!("this binary has no vmselect server")),
        };
        match server {
            Ok(stop_server) => *VMSELECT_SERVER.lock() = Some(stop_server),
            Err(e) => fatalf!("cannot create a server with -vmselectAddr={}: {:#}", addr, e),
        }
    }

    *INSTANCE.write() = Some(Instance { vms, metrics: set });
}

/// Closes the storage opened by [`init`].
pub fn stop() {
    let (vms, set) = match &*INSTANCE.read() {
        Some(instance) => (Arc::clone(&instance.vms), Arc::clone(&instance.metrics)),
        None => panicf!("BUG: the storage isn't initialized"),
    };
    // Deregister storage metrics.
    metrics::unregister_set(&set, true);

    infof!("gracefully closing the storage at {}", data_path());
    let start = clock::monotonic_nanos();

    let stop_server = VMSELECT_SERVER.lock().take();
    if let Some(stop_server) = stop_server {
        stop_server();
    }
    vms.stop();
    infof!("successfully closed the storage in {:.3} seconds", elapsed_secs(start));

    fs::must_stop_dir_remover();
    infof!("the vmstorage has been stopped");
}
