//! Removal of directories which survives crashes and NFS "silly renames".
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use vm_runtime::{clock, counter, errorf, fatalf, metrics, panicf};

use super::{is_path_exist, must_read_dir, must_sync_path, remove_all, remove_path};

/// Directories holding this file are scheduled for removal.
pub(super) const DELETE_DIR_FILENAME: &str = ".delete-this-dir";

const MAX_PENDING_DIRS: usize = 1024;

static PENDING: Mutex<usize> = Mutex::new(0);
static PENDING_DONE: Condvar = Condvar::new();

counter!(NFS_FAILED_ATTEMPTS, "vm_nfs_dir_remove_failed_attempts_total");
inventory::submit! {
    metrics::Init(|| metrics::register_gauge("vm_nfs_pending_dirs_to_remove", || *PENDING.lock() as f64))
}

/// Removes `dir` with all its contents.
///
/// The removal may be partial after a crash. Callers check [`is_partially_removed_dir`] at startup
/// and call this again. Atomic renaming isn't used, since NFS and object storage lack it.
pub fn must_remove_dir(dir: impl AsRef<Path>) {
    let dir = dir.as_ref();
    if !is_path_exist(dir) {
        return;
    }
    let marker = dir.join(DELETE_DIR_FILENAME);
    match std::fs::File::create(&marker) {
        Ok(f) => super::must_close(f),
        Err(e) => panicf!("FATAL: cannot create {marker:?} while deleting {dir:?}: {e}"),
    }
    // Make sure the marker is visible in the directory.
    must_sync_path(dir);
    if try_remove_dir(dir) {
        return;
    }

    // NFS may need time to finish a "silly rename", so retry in the background.
    {
        let mut pending = PENDING.lock();
        if *pending >= MAX_PENDING_DIRS {
            panicf!(
                "FATAL: cannot schedule {dir:?} for removal, since the removal queue is full ({MAX_PENDING_DIRS} entries)"
            );
        }
        *pending += 1;
    }
    let dir = dir.to_owned();
    std::thread::spawn(move || {
        while !try_remove_dir(&dir) {
            clock::sleep(Duration::from_secs(1));
        }
        *PENDING.lock() -= 1;
        PENDING_DONE.notify_all();
    });
}

/// Whether `dir` was partially removed because of a crash during [`must_remove_dir`].
pub fn is_partially_removed_dir(dir: impl AsRef<Path>) -> bool {
    let entries = must_read_dir(dir);
    // Empty directories are left by a crash between removing the marker and the directory.
    entries.is_empty()
        || entries.iter().any(|e| e.file_name() == DELETE_DIR_FILENAME && !e.file_type().is_ok_and(|t| t.is_dir()))
}

fn is_nfs_name(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".nfs")
}

/// Returns false if the removal must be retried because of NFS. Panics on other failures.
fn try_remove_dir(dir: &Path) -> bool {
    let must_retry = AtomicBool::new(false);
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in must_read_dir(dir) {
        let name = entry.file_name();
        if is_nfs_name(&name) {
            // NFS removes these itself once they are unused.
            must_retry.store(true, Ordering::Relaxed);
        } else if name != DELETE_DIR_FILENAME {
            paths.push(entry.path());
        }
    }
    // Parallel removal is much faster on high-latency storage.
    let remove = |path: &PathBuf| {
        if let Err(e) = remove_all(path) {
            if !is_temporary_nfs_error(&e) {
                fatalf!("FATAL: cannot remove {path:?}: {e}");
            }
            must_retry.store(true, Ordering::Relaxed);
        }
    };
    if paths.len() == 1 {
        remove(&paths[0]);
    } else if !paths.is_empty() {
        std::thread::scope(|s| {
            for chunk in paths.chunks(paths.len().div_ceil(32)) {
                s.spawn(|| chunk.iter().for_each(remove));
            }
        });
    }
    if must_retry.load(Ordering::Relaxed) {
        NFS_FAILED_ATTEMPTS.inc();
        return false;
    }
    // The removals must be durable before the marker goes away.
    must_sync_path(dir);

    // New stale NFS files may have appeared meanwhile.
    if must_read_dir(dir).iter().any(|e| is_nfs_name(&e.file_name())) {
        NFS_FAILED_ATTEMPTS.inc();
        return false;
    }
    if !try_remove_path(&dir.join(DELETE_DIR_FILENAME)) {
        return false;
    }
    // Some filesystems such as OSSFS2 need this for removing all the metadata files.
    must_sync_path(dir);
    // The parent isn't synced: a directory which survives a crash is removed on the next start.
    try_remove_path(dir)
}

fn try_remove_path(path: &Path) -> bool {
    match remove_path(path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) if is_temporary_nfs_error(&e) => {
            NFS_FAILED_ATTEMPTS.inc();
            false
        }
        Err(e) => fatalf!("FATAL: cannot remove {path:?}: {e}"),
    }
}

/// Some NFS implementations return EEXIST instead of ENOTEMPTY.
/// Stale file handles aren't temporary: they mean that the locking options are wrong.
fn is_temporary_nfs_error(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EEXIST | libc::ENOTEMPTY | libc::EBUSY))
}

/// Waits for up to 10 seconds for the pending removals. Call at the end of a graceful shutdown.
pub fn must_stop_dir_remover() {
    const MAX_WAIT: Duration = Duration::from_secs(10);
    let mut pending = PENDING.lock();
    let timed_out = PENDING_DONE.wait_while_for(&mut pending, |n| *n > 0, MAX_WAIT).timed_out();
    if timed_out && *pending > 0 {
        errorf!(
            "cannot stop dirRemover in {MAX_WAIT:?}; the remaining partially deleted directories should be automatically removed on the next startup"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::DELETE_DIR_FILENAME;

    #[test]
    fn is_partially_removed_dir() {
        for (dir_name, filename, want) in [
            ("partially_deleted", DELETE_DIR_FILENAME, true),
            ("empty_dir", "", true),
            ("regular_dir", "index.bin", false),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join(dir_name);
            std::fs::create_dir(&dir).unwrap();
            if !filename.is_empty() {
                std::fs::File::create(dir.join(filename)).unwrap();
            }
            assert_eq!(super::is_partially_removed_dir(&dir), want, "{dir_name}");
        }
    }

    #[test]
    fn try_remove_dir() {
        let f = |files: &[String], want: bool| {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("d");
            std::fs::create_dir(&dir).unwrap();
            for name in files {
                std::fs::write(dir.join(name), "empty").unwrap();
            }
            assert_eq!(super::try_remove_dir(&dir), want, "{files:?}");
            assert_eq!(dir.exists(), !want);
        };
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        // regular delete
        f(&names(&["metadata.bin", DELETE_DIR_FILENAME]), true);
        // has stale nfs file
        f(&names(&[".nfs0000", DELETE_DIR_FILENAME]), false);
        // empty dir
        f(&names(&[DELETE_DIR_FILENAME]), true);
        // delete many files concurrent
        let mut many: Vec<String> = (0..60).map(|i| format!("metadata_{i}.bin")).collect();
        many.push(DELETE_DIR_FILENAME.to_owned());
        f(&many, true);
    }
}
