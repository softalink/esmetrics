//! `lib/appmetrics`: the `/metrics` page of the app.
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::flagutil::{all_flags, shown_flag_value};
use crate::gofmt::quote;
use crate::{buildinfo, cgroup, clock, flag, memory, metrics, os};

flag!(
    EXPOSE_METADATA: bool,
    "metrics.exposeMetadata",
    false,
    "Whether to expose TYPE and HELP metadata at the /metrics page, which is exposed at -httpListenAddr . The metadata may be needed when the /metrics page is consumed by systems, which require this information. For example, Managed Prometheus in Google Cloud - https://cloud.google.com/stackdriver/docs/managed-prometheus/troubleshooting#missing-metric-type"
);

/// The page, regenerated at most once per second.
static CACHE: Mutex<(i64, String)> = Mutex::new((i64::MIN, String::new()));

/// The start time on the wall clock and on the monotonic one.
static START_NANOS: LazyLock<(i64, i64)> = LazyLock::new(|| (clock::now_nanos(), clock::monotonic_nanos()));

/// Takes [`START_NANOS`] before `main`, as Go does with a package variable.
extern "C" fn take_start_time() {
    LazyLock::force(&START_NANOS);
}

// SAFETY: the loader or the C runtime calls the functions of this section before `main`; this one only
// reads the clocks, which needs nothing initialized by the program.
#[used]
#[cfg_attr(unix, unsafe(link_section = ".init_array"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static TAKE_START_TIME: extern "C" fn() = take_start_time;

/// Appends all the registered metrics to `out` in Prometheus exposition format.
pub fn write_prometheus_metrics(out: &mut String) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| metrics::expose_metadata(*EXPOSE_METADATA.get()));
    let now = clock::monotonic_nanos();
    let mut cache = CACHE.lock();
    if now.saturating_sub(cache.0) > 1_000_000_000 {
        let mut page = String::new();
        write_all_metrics(&mut page);
        write_os_metrics(&mut page);
        *cache = (now, page);
    }
    out.push_str(&cache.1);
}

fn write_all_metrics(out: &mut String) {
    let (start_nanos, start_monotonic_nanos) = *START_NANOS;
    metrics::write_prometheus(out);
    metrics::write_process_metrics(out);
    metrics::write_fd_metrics(out);

    let version = format!(
        "vm_app_version{{version={}, short_version={}}}",
        quote(buildinfo::metrics_version()),
        quote(buildinfo::short_version())
    );
    metrics::write_gauge_u64(out, &version, 1);
    metrics::write_gauge_u64(out, "vm_allowed_memory_bytes", memory::allowed() as u64);
    metrics::write_gauge_u64(out, "vm_available_memory_bytes", (memory::allowed() + memory::remaining()) as u64);
    metrics::write_gauge_u64(out, "vm_available_cpu_cores", cgroup::available_cpus() as u64);
    metrics::write_gauge_u64(out, "vm_gogc", cgroup::get_gogc().max(0) as u64);

    let enabled = MARKER_ENABLED.load(Ordering::Acquire);
    let unclean = PREV_SHUTDOWN_UNCLEAN.load(Ordering::Acquire);
    let start_name = if enabled && unclean == 1 {
        "vm_app_start_timestamp{prev_shutdown_unclean=\"true\"}"
    } else {
        "vm_app_start_timestamp"
    };
    metrics::write_gauge_u64(out, start_name, (start_nanos / 1_000_000_000).unsigned_abs());
    let uptime = clock::monotonic_nanos().saturating_sub(start_monotonic_nanos) / 1_000_000_000;
    metrics::write_gauge_u64(out, "vm_app_uptime_seconds", uptime.unsigned_abs());
    if enabled {
        metrics::write_gauge_u64(out, "vm_app_prev_shutdown_unclean", unclean);
    }

    // Flags as metrics.
    metrics::write_metadata_if_needed(out, "flag", "gauge");
    for (name, flag) in all_flags() {
        let value = flag.value_string();
        let value = shown_flag_value(name, &value);
        let is_set = flag.is_set();
        out.push_str(&format!("flag{{name={}, value={}, is_set=\"{is_set}\"}} 1\n", quote(name), quote(&value)));
    }
}

fn write_os_metrics(out: &mut String) {
    static NAME: LazyLock<String> = LazyLock::new(|| {
        let (name, release) = crate::os::name_and_release();
        let release = release.unwrap_or_else(|err| {
            crate::warnf!("vm_os_info metric will miss release info since syscall.Uname failed: {err}");
            String::new()
        });
        format!("vm_os_info{{os={}, release={}}}", quote(name), quote(&release))
    });
    metrics::write_gauge_u64(out, &NAME, 1);
}

/// The marker file used to detect a previous unclean shutdown.
pub const UNCLEAN_SHUTDOWN_MARKER_FILENAME: &str = ".vm_app_running";

static MARKER_ENABLED: AtomicBool = AtomicBool::new(false);
static PREV_SHUTDOWN_UNCLEAN: AtomicU64 = AtomicU64::new(0);

/// Creates the marker file in `dir`. Call once at startup, and remove it on exit.
pub fn must_create_unclean_shutdown_marker(dir: &Path) {
    if MARKER_ENABLED.swap(true, Ordering::AcqRel) {
        crate::fatalf!("BUG: unclean shutdown marker was already initialized. It could only be called once");
    }
    let marker = dir.join(UNCLEAN_SHUTDOWN_MARKER_FILENAME);
    match os::set_mode(OpenOptions::new().write(true).create_new(true), 0o600).open(&marker) {
        Ok(_) => PREV_SHUTDOWN_UNCLEAN.store(0, Ordering::Release),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            PREV_SHUTDOWN_UNCLEAN.store(1, Ordering::Release);
            crate::warnf!(
                "Previous shutdown was unclean since file {marker:?} exists. Please check logs and investigate the reason of unclean shutdown"
            );
        }
        Err(err) => crate::panicf!("FATAL: cannot create unclean shutdown marker {marker:?}: {err}"),
    }
}

/// Removes the marker file. Call as late as possible before the program exits.
pub fn must_remove_unclean_shutdown_marker(dir: &Path) {
    if !MARKER_ENABLED.load(Ordering::Acquire) {
        crate::fatalf!("BUG: unclean shutdown marker was not initialized with MustCreateUncleanShutdownMarker call");
    }
    let marker = dir.join(UNCLEAN_SHUTDOWN_MARKER_FILENAME);
    if let Err(err) = std::fs::remove_file(&marker) {
        crate::fatalf!("FATAL: cannot remove unclean shutdown marker {marker:?}: {err}");
    }
    // Directories can't be synced on Windows. The same durability as `esm_fs::fs::must_sync_path`, which this crate can't depend on.
    if cfg!(unix)
        && let Err(err) = std::fs::File::open(dir).and_then(|d| d.sync_all())
    {
        crate::panicf!("FATAL: cannot flush {dir:?} to storage: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> String {
        let mut out = String::new();
        write_all_metrics(&mut out);
        out
    }

    fn must_contain_unclean_shutdown_metric(value: u64) {
        let out = page();
        let want = format!("vm_app_prev_shutdown_unclean {value}\n");
        assert!(out.contains(&want), "missing {want:?} in the exported app metrics");
        let mut names = ["\nvm_app_start_timestamp ", "\nvm_app_start_timestamp{prev_shutdown_unclean=\"true\"} "];
        if value == 1 {
            names.reverse();
        }
        assert!(out.contains(names[0]), "missing {:?}", names[0]);
        assert!(!out.contains(names[1]), "unexpected {:?}", names[1]);
    }

    #[test]
    fn unclean_shutdown_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let marker = dir.join(UNCLEAN_SHUTDOWN_MARKER_FILENAME);

        // The unclean shutdown logic is disabled, so its metric must not be exposed.
        let out = page();
        assert!(!out.contains("vm_app_prev_shutdown_unclean"));
        assert!(!out.contains("prev_shutdown_unclean=\"true\""));

        // A clean start reports 0.
        must_create_unclean_shutdown_marker(dir);
        must_contain_unclean_shutdown_metric(0);
        assert!(marker.exists(), "no running marker after the first start");
        must_remove_unclean_shutdown_marker(dir);
        assert!(!marker.exists(), "unexpected running marker after a clean shutdown");
        MARKER_ENABLED.store(false, Ordering::Release);

        // A previous unclean shutdown reports 1.
        std::fs::write(&marker, b"").unwrap();
        must_create_unclean_shutdown_marker(dir);
        must_contain_unclean_shutdown_metric(1);
        must_remove_unclean_shutdown_marker(dir);
        assert!(!marker.exists(), "unexpected running marker after a clean shutdown");
        MARKER_ENABLED.store(false, Ordering::Release);
    }

    #[test]
    fn exports_flags_and_caches_the_page() {
        let mut first = String::new();
        write_prometheus_metrics(&mut first);
        assert!(first.contains("flag{name=\"memory.allowedPercent\", value=\"60\", is_set=\"false\"} 1\n"), "{first}");
        assert!(
            first.contains("process_cpu_seconds_total ")
                && first.contains(&format!("vm_os_info{{os=\"{}\"", std::env::consts::OS))
        );
        assert!(first.contains("process_memory_limit_bytes ") && first.contains("process_cpu_cores_available "));
    }
}
