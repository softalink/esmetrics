//! `lib/fs/fsutil`.
use std::sync::LazyLock;

use esm_runtime::{cgroup, flag};
use parking_lot::{Condvar, Mutex};

flag!(
    MAX_CONCURRENCY: usize,
    "fs.maxConcurrency",
    (16 * cgroup::available_cpus()).min(256),
    "The maximum number of concurrent goroutines to work with files; smaller values may help reducing Go scheduling latency on systems with small number of CPU cores; higher values may help reducing data ingestion latency on systems with high-latency storage such as NFS or Ceph",
    hint = "16x CPU cores, capped at 256"
);

/// Whether fsync is skipped, which speeds up tests working with files.
///
/// Set `DISABLE_FSYNC_FOR_TESTING` to choose. It is skipped by default only in the tests of this crate.
pub fn is_fsync_disabled() -> bool {
    static DISABLED: LazyLock<bool> =
        LazyLock::new(|| is_fsync_disabled_internal(std::env::var("DISABLE_FSYNC_FOR_TESTING").ok().as_deref()));
    *DISABLED
}

fn is_fsync_disabled_internal(env: Option<&str>) -> bool {
    match env {
        None | Some("") => cfg!(test),
        Some(s) => matches!(s, "1" | "t" | "T" | "true" | "TRUE" | "True"),
    }
}

/// The process-wide limit on concurrent file operations.
struct Permits {
    free: Mutex<usize>,
    released: Condvar,
}

static PERMITS: LazyLock<Permits> =
    LazyLock::new(|| Permits { free: Mutex::new((*MAX_CONCURRENCY.get()).max(1)), released: Condvar::new() });

struct Permit;

impl Permit {
    fn acquire() -> Self {
        let mut free = PERMITS.free.lock();
        while *free == 0 {
            PERMITS.released.wait(&mut free);
        }
        *free -= 1;
        Permit
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        *PERMITS.free.lock() += 1;
        PERMITS.released.notify_one();
    }
}

/// Runs `f` for every task in parallel, within `-fs.maxConcurrency` over the whole process.
pub(crate) fn run_parallel<T: Send>(tasks: impl IntoIterator<Item = T>, f: impl Fn(T) + Sync) {
    let f = &f;
    std::thread::scope(|s| {
        for task in tasks {
            let permit = Permit::acquire();
            s.spawn(move || {
                f(task);
                drop(permit);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn is_fsync_disabled_internal() {
        let f = |value: &str, want: bool| {
            assert_eq!(super::is_fsync_disabled_internal(Some(value)), want, "DISABLE_FSYNC_FOR_TESTING={value:?}");
        };
        // fsync must be unconditionally disabled in tests
        f("", true);

        f("TRUE", true);
        f("True", true);
        f("true", true);
        f("T", true);
        f("t", true);
        f("1", true);
        f("FALSE", false);
        f("False", false);
        f("false", false);
        f("F", false);
        f("f", false);
        f("0", false);

        f("unsupported", false);
        f("tRuE", false);
    }
}
