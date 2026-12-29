//! Performs backups of snapshots.
use anyhow::{Context as _, Result, bail};
use vm_backup::actions::{Backup, RemoteBackupCopy, new_remote_fs};
use vm_backup::common::{OriginFs, RemoteFs};
use vm_backup::{Context, abs, fslocal, fsnil, join, rel, snapshot};
use vm_http::url::Url;
use vm_http::{httpserver, pushmetrics};
use vm_runtime::flagutil::{Bytes, register_secret_flag};
use vm_runtime::{buildinfo, clock, envflag, fatalf, flag, flagutil, infof, logger, metrics, procutil, redact, warnf};
use vm_util::snapshotutil;

flag!(HTTP_LISTEN_ADDR: String, "httpListenAddr", ":8420".into(),
    "Address for exporting metrics at /metrics page. Use unix:/path/to/socket to listen on Unix domain socket");
flag!(STORAGE_DATA_PATH: String, "storageDataPath", "victoria-metrics-data".into(),
    "Path to VictoriaMetrics data. Must match -storageDataPath from VictoriaMetrics or vmstorage");
flag!(SNAPSHOT_NAME: String, "snapshotName", String::new(),
    "Name for the snapshot to backup. See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-work-with-snapshots. There is no need in setting -snapshotName if -snapshot.createURL is set");
flag!(SNAPSHOT_CREATE_URL: String, "snapshot.createURL", String::new(),
    "VictoriaMetrics create snapshot url. When this is given a snapshot will automatically be created during backup. Example: http://victoriametrics:8428/snapshot/create . There is no need in setting -snapshotName if -snapshot.createURL is set");
flag!(SNAPSHOT_DELETE_URL: String, "snapshot.deleteURL", String::new(),
    "VictoriaMetrics delete snapshot url. Optional. Will be generated from -snapshot.createURL if not provided. All created snapshots will be automatically deleted. Example: http://victoriametrics:8428/snapshot/delete");
flag!(DST: String, "dst", String::new(),
    "Where to put the backup on the remote storage. Example: gs://bucket/path/to/backup, s3://bucket/path/to/backup, azblob://container/path/to/backup or fs:///path/to/local/backup/dir\n-dst can point to the previous backup. In this case incremental backup is performed, i.e. only changed data is uploaded\nNote: If custom S3 endpoint is used, URL should contain only name of the bucket, while hostname of S3 server must be specified via the -customS3Endpoint command-line flag.");
flag!(ORIGIN: String, "origin", String::new(),
    "Optional origin directory on the remote storage with old backup for server-side copying when performing full backup. This speeds up full backups");
flag!(CONCURRENCY: i64, "concurrency", 10,
    "The number of concurrent workers. Higher concurrency may reduce backup duration");
flag!(MAX_BYTES_PER_SECOND: Bytes, "maxBytesPerSecond", Bytes::new(0),
    "The maximum upload speed. There is no limit if it is set to 0");

const USAGE: &str = "
vmbackup performs backups for VictoriaMetrics data from instant snapshots to gcs, s3, azblob
or local filesystem. Backed up data can be restored with vmrestore.

See the docs at https://docs.victoriametrics.com/victoriametrics/vmbackup/ .
";

/// Flags of the linked crates which this program has no use for.
const UNUSED_FLAGS: &[&str] =
    &["denyQueryTracing", "insert.maxQueueDuration", "maxConcurrentInserts", "rpc.handshakeTimeout"];

/// The same for the metrics.
fn is_unused_metric(name: &str) -> bool {
    name.starts_with("vm_concurrent_insert_") || name.starts_with("vm_zstd_block_")
}

/// The version reported unless `VM_BUILD_VERSION` is set at build time.
const DEFAULT_VERSION: &str = concat!("vmbackup-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10");

pub fn main() {
    let open_files_limit = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    flagutil::exclude_flags(|name| UNUSED_FLAGS.contains(&name));
    metrics::exclude_metrics(is_unused_metric);
    envflag::parse(USAGE);
    init_secret_flags();
    buildinfo::init();
    logger::init();
    if let Err(e) = open_files_limit {
        warnf!("cannot raise the limit on the number of open files: {}", e);
    }

    let listen_addrs = vec![HTTP_LISTEN_ADDR.get().clone()];
    httpserver::check_health(&listen_addrs);

    let ctx = Context::default();
    let canceled = ctx.clone();
    std::thread::spawn(move || {
        procutil::wait_for_sigterm();
        infof!("received stop signal, canceling backup operation");
        canceled.cancel();
    });

    let created = (!SNAPSHOT_CREATE_URL.get().is_empty()).then(|| create_snapshot(&ctx));
    let snapshot_name = created.as_ref().map_or(SNAPSHOT_NAME.get(), |s| &s.name);

    httpserver::set_heap_profiler(vm_alloc::heap_profile);
    httpserver::serve(&listen_addrs, httpserver::handler(|_, _| false), httpserver::ServeOptions::default());
    pushmetrics::init();
    let result = make_backup(&ctx, snapshot_name);
    // This must be done before a fatal error, too.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2055
    if let Some(s) = &created {
        s.delete();
    }
    if let Err(e) = result {
        fatalf!("cannot create backup: {:#}", e);
    }
    pushmetrics::stop_and_push();

    let start = clock::monotonic_nanos();
    infof!("gracefully shutting down http server for metrics at \"[{}]\"", listen_addrs[0]);
    if let Err(e) = httpserver::stop(&listen_addrs) {
        fatalf!("cannot stop http server for metrics: {:#}", e);
    }
    let seconds = (clock::monotonic_nanos() - start) as f64 / 1e9;
    infof!("successfully shut down http server for metrics in {:.3} seconds", seconds);
}

/// A snapshot made for this backup.
struct CreatedSnapshot {
    name: String,
    delete_url: String,
}

impl CreatedSnapshot {
    fn delete(&self) {
        // Do not use the context of the backup here, as it may be canceled if the process is interrupted.
        if let Err(e) = snapshot::delete(&Context::default(), &self.delete_url, &self.name) {
            fatalf!("cannot delete snapshot: {:#}", e);
        }
    }
}

fn create_snapshot(ctx: &Context) -> CreatedSnapshot {
    let create_url = SNAPSHOT_CREATE_URL.get();
    if !SNAPSHOT_NAME.get().is_empty() {
        fatalf!(
            "-snapshotName shouldn't be set if -snapshot.createURL is set, since snapshots are created automatically in this case"
        );
    }
    let shown = |name: &str, url: &str| match Url::parse(url) {
        Ok(u) => u.redacted(),
        // The parser quotes the URL in its errors.
        Err(_) => fatalf!("cannot parse {}: {:?}", name, redact::url(url)),
    };
    infof!("Snapshot create url {}", shown("snapshotCreateURL", create_url));
    let delete_url = match SNAPSHOT_DELETE_URL.get().as_str() {
        "" => create_url.replacen("/create", "/delete", 1),
        url => url.to_owned(),
    };
    infof!("Snapshot delete url {}", shown("snapshotDeleteURL", &delete_url));
    match snapshot::create(ctx, create_url) {
        Ok(name) => CreatedSnapshot { name, delete_url },
        Err(e) => fatalf!("cannot create snapshot: {:#}", e),
    }
}

fn make_backup(ctx: &Context, snapshot_name: &str) -> Result<()> {
    let concurrency = usize::try_from(*CONCURRENCY.get()).unwrap_or(1);
    let dst = new_dst_fs(ctx)?;
    if snapshot_name.is_empty() {
        // Make server-side copy from -origin to -dst
        if ORIGIN.get().is_empty() {
            bail!("-origin cannot be empty when -snapshotName and -snapshot.createURL aren't set");
        }
        let origin = new_origin_fs(ctx)?;
        RemoteBackupCopy { concurrency, src: &*origin, dst: &*dst }.run()?;
        origin.must_stop();
    } else {
        // Make backup from the snapshot to -dst
        let src = new_src_fs(snapshot_name)?;
        let origin: Box<dyn OriginFs> = if ORIGIN.get().is_empty() { Box::new(fsnil::Fs) } else { new_origin_fs(ctx)? };
        Backup { concurrency, src: &src, dst: &*dst, origin: Some(&*origin) }.run()?;
        origin.must_stop();
    }
    dst.must_stop();
    Ok(())
}

fn new_src_fs(snapshot_name: &str) -> Result<fslocal::Fs> {
    snapshotutil::validate(snapshot_name).with_context(|| format!("invalid -snapshotName={snapshot_name:?}"))?;
    let snapshot_path = join(&join(STORAGE_DATA_PATH.get(), "snapshots"), snapshot_name);

    // Verify the snapshot exists.
    let info =
        std::fs::metadata(&snapshot_path).with_context(|| format!("cannot open snapshot at {snapshot_path:?}"))?;
    if !info.is_dir() {
        bail!("snapshot {snapshot_path:?} must be a directory");
    }
    fslocal::Fs::new(&snapshot_path, MAX_BYTES_PER_SECOND.get().int_n()).context("cannot initialize fs")
}

fn new_dst_fs(ctx: &Context) -> Result<Box<dyn RemoteFs>> {
    let (dst, data_path) = (DST.get(), STORAGE_DATA_PATH.get());
    let fs = new_remote_fs(ctx, dst).with_context(|| format!("cannot parse `-dst`={dst:?}"))?;
    if has_filepath_prefix(dst, data_path) {
        bail!(
            "-dst={dst:?} can not point to the directory with VictoriaMetrics data (aka -storageDataPath={data_path:?})"
        );
    }
    Ok(fs)
}

fn has_filepath_prefix(path: &str, prefix: &str) -> bool {
    let Some(path) = path.strip_prefix("fs://") else { return false };
    let (Ok(path), Ok(prefix)) = (abs(path), abs(prefix)) else { return false };
    // If the path can be related only with . as first char, then it isn't inside of the prefix.
    path == prefix || rel(&prefix, &path).is_some_and(|r| !r.starts_with('.'))
}

fn new_origin_fs(ctx: &Context) -> Result<Box<dyn RemoteFs>> {
    let origin = ORIGIN.get();
    new_remote_fs(ctx, origin).with_context(|| format!("cannot parse `-origin`={origin:?}"))
}

/// Must be called after flag parsing and before logger init.
fn init_secret_flags() {
    register_secret_flag("snapshot.createURL");
    register_secret_flag("snapshot.deleteURL");
    pushmetrics::init_secret_flags();
}

#[cfg(test)]
mod tests {
    #[test]
    fn has_filepath_prefix() {
        let f = |dst: &str, storage_data_path: &str, expected: bool| {
            let result = super::has_filepath_prefix(dst, storage_data_path);
            assert_eq!(result, expected, "{dst:?} {storage_data_path:?}");
        };
        let pwd = vm_backup::abs("").unwrap();
        let pwd = |s: &str| format!("{pwd}{s}");
        let fs = |s: &str| format!("fs://{}", pwd(s));

        f("s3://foo/bar", "foo", false);
        f(&fs("/foo"), "foo", true);
        f(&fs("/foo"), "foo/bar", false);
        f(&fs("/foo/bar"), "foo", true);
        f(&fs("/foo"), "bar", false);
        f(&fs("/foo"), &pwd("/foo"), true);
        f(&fs("/foo"), &pwd("/foo/bar"), false);
        f(&fs("/foo/bar"), &pwd("/foo"), true);
        f(&fs("/foo"), &pwd("/bar"), false);
        f("fs:///data1", "/data", false);
        f("fs:///data", "/data1", false);
        f("fs:///data", "/data/foo", false);
        f("fs:///data/foo", "/data", true);
        f("fs:///data/foo/", "/data/", true);
    }
}
