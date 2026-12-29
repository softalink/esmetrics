//! Restores backups made by vmbackup.
use anyhow::{Context as _, Result, bail};
use vm_backup::actions::{Restore, new_remote_fs};
use vm_backup::common::RemoteFs;
use vm_backup::{Context, fslocal};
use vm_http::{httpserver, pushmetrics};
use vm_runtime::flagutil::{Bytes, RetentionDuration};
use vm_runtime::{buildinfo, clock, envflag, fatalf, flag, flagutil, infof, logger, metrics, procutil, warnf};
use vm_util::regexutil::{CompiledRegex, compile};

flag!(HTTP_LISTEN_ADDR: String, "httpListenAddr", ":8421".into(),
    "Address for exporting metrics at /metrics page. Use unix:/path/to/socket to listen on Unix domain socket");
flag!(SRC: String, "src", String::new(),
    "Source path with backup on the remote storage. Example: gs://bucket/path/to/backup, s3://bucket/path/to/backup, azblob://container/path/to/backup or fs:///path/to/local/backup\nNote: If custom S3 endpoint is used, URL should contain only name of the bucket, while hostname of S3 server must be specified via the -customS3Endpoint command-line flag.");
flag!(STORAGE_DATA_PATH: String, "storageDataPath", "victoria-metrics-data".into(),
    "Destination path where backup must be restored. VictoriaMetrics must be stopped when restoring from backup. -storageDataPath dir can be non-empty. In this case the contents of -storageDataPath dir is synchronized with -src contents, i.e. it works like 'rsync --delete'");
flag!(CONCURRENCY: i64, "concurrency", 10,
    "The number of concurrent workers. Higher concurrency may reduce restore duration");
flag!(MAX_BYTES_PER_SECOND: Bytes, "maxBytesPerSecond", Bytes::new(0),
    "The maximum download speed. There is no limit if it is set to 0");
flag!(SKIP_BACKUP_COMPLETE_CHECK: bool, "skipBackupCompleteCheck", false,
    "Whether to skip checking for 'backup complete' file in -src. This may be useful for restoring from old backups, which were created without 'backup complete' file");
flag!(SKIP_PREALLOCATION: bool, "skipFilePreallocation", false,
    "Whether to skip pre-allocated files. This will likely be slower in most cases, but allows restores to resume mid file on failure");
flag!(RESTORE_SINCE: RetentionDuration, "restoreSince", RetentionDuration::new(""),
    "If set, restores every monthly partition that overlaps the last restoreSince. Partitions are restored whole, so they may contain data older than restoreSince. For example, -restoreSince=5d run on 2026-11-03 restores two partitions: 2026_10 and 2026_11. This reduces the download size when only recent data is needed and helps avoid over-provisioning disk space. Local partitions in -storageDataPath that are not restored are removed.");
flag!(RESTORE_PARTITIONS: String, "restorePartitions", String::new(),
    "If set, restores every monthly partition whose name (YYYY_MM) matches the restorePartitions regular expression. Non-partition files (metadata, etc.) are always restored. For example, -restorePartitions='2026_0[1-6]' restores 2026_01 through 2026_06. Local partitions in -storageDataPath that are not restored are removed.");
flag!(ALLOW_PARTIAL_RESTORE_WITHOUT_LEGACY_INDEX: bool, "allowPartialRestoreWithoutLegacyIndex", false,
    "Whether to allow a partial restore (-restoreSince or -restorePartitions) of a backup containing the legacy non-partitioned IndexDB created before v1.133.0. The legacy IndexDB is never restored in a partial restore, so data written before the upgrade to v1.133.0 isn't searchable after it. Without this flag, such a partial restore fails");

const USAGE: &str = "
vmrestore restores VictoriaMetrics data from backups made by vmbackup.

See the docs at https://docs.victoriametrics.com/victoriametrics/vmrestore/ .
";

/// Flags of the linked crates which this program has no use for.
const UNUSED_FLAGS: &[&str] = &[
    "denyQueryTracing",
    "insert.maxQueueDuration",
    "maxConcurrentInserts",
    "rpc.handshakeTimeout",
    "snapshot.tlsCAFile",
    "snapshot.tlsCertFile",
    "snapshot.tlsInsecureSkipVerify",
    "snapshot.tlsKeyFile",
    "snapshot.tlsServerName",
];

/// The same for the metrics.
fn is_unused_metric(name: &str) -> bool {
    name.starts_with("vm_concurrent_insert_") || name.starts_with("vm_zstd_block_")
}

/// The version reported unless `VM_BUILD_VERSION` is set at build time.
const DEFAULT_VERSION: &str = concat!("vmrestore-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10");

pub fn main() {
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    flagutil::exclude_flags(|name| UNUSED_FLAGS.contains(&name));
    metrics::exclude_metrics(is_unused_metric);
    envflag::parse(USAGE);
    pushmetrics::init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }
    let restore_partitions = compile_restore_partitions();

    let listen_addrs = vec![HTTP_LISTEN_ADDR.get().clone()];
    httpserver::check_health(&listen_addrs);
    httpserver::set_heap_profiler(vm_alloc::heap_profile);
    httpserver::serve(&listen_addrs, httpserver::handler(|_, _| false), httpserver::ServeOptions::default());

    let ctx = Context::default();
    let canceled = ctx.clone();
    std::thread::spawn(move || {
        procutil::wait_for_sigterm();
        infof!("received stop signal, canceling restore operation");
        canceled.cancel();
    });

    let src = new_src_fs(&ctx).unwrap_or_else(|e| fatalf!("{:#}", e));
    let mut dst = new_dst_fs().unwrap_or_else(|e| fatalf!("{:#}", e));
    pushmetrics::init();
    let mut restore = Restore {
        concurrency: usize::try_from(*CONCURRENCY.get()).unwrap_or(1),
        src: &*src,
        dst: &mut dst,
        skip_backup_complete_check: *SKIP_BACKUP_COMPLETE_CHECK.get(),
        skip_preallocation: *SKIP_PREALLOCATION.get(),
        restore_since: RESTORE_SINCE.get().duration(),
        restore_partitions,
        allow_partial_restore_without_legacy_index: *ALLOW_PARTIAL_RESTORE_WITHOUT_LEGACY_INDEX.get(),
    };
    if let Err(e) = restore.run(&ctx) {
        fatalf!("cannot restore from backup: {:#}", e);
    }
    pushmetrics::stop_and_push();
    src.must_stop();

    let start = clock::monotonic_nanos();
    infof!("gracefully shutting down http server for metrics at \"[{}]\"", listen_addrs[0]);
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop http server for metrics: {:#}", e);
    }
    let seconds = (clock::monotonic_nanos() - start) as f64 / 1e9;
    infof!("successfully shut down http server for metrics in {:.3} seconds", seconds);
}

/// Compiles `-restorePartitions` and checks the flags for partial restores.
fn compile_restore_partitions() -> Option<CompiledRegex> {
    let expr = RESTORE_PARTITIONS.get();
    let is_partial = !expr.is_empty() || !RESTORE_SINCE.get().duration().is_zero();
    let re = (!expr.is_empty())
        .then(|| compile(expr).unwrap_or_else(|e| fatalf!("invalid -restorePartitions={:?}: {:#}", expr, e)));
    if *ALLOW_PARTIAL_RESTORE_WITHOUT_LEGACY_INDEX.get() && !is_partial {
        fatalf!(
            "invalid flag combination: -allowPartialRestoreWithoutLegacyIndex can only be set for partial restore, i.e. when either of -restoreSince or -restorePartitions is set"
        );
    }
    re
}

fn new_dst_fs() -> Result<fslocal::Fs> {
    let dir = STORAGE_DATA_PATH.get();
    if dir.is_empty() {
        bail!("`-storageDataPath` cannot be empty");
    }
    fslocal::Fs::new(dir, MAX_BYTES_PER_SECOND.get().int_n()).context("cannot initialize local fs")
}

fn new_src_fs(ctx: &Context) -> Result<Box<dyn RemoteFs>> {
    let src = SRC.get();
    new_remote_fs(ctx, src).with_context(|| format!("cannot parse `-src`={src:?}"))
}
