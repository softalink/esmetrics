//! `lib/fs`: durable file system operations. Failures are broken invariants, so they panic.
use std::collections::HashMap;
use std::fs::{DirEntry, File};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use esm_runtime::gofmt::quote;
use esm_runtime::{clock, metrics, panicf};
use parking_lot::Mutex;

use crate::filestream::{self, ReadCloser, WriteCloser};

mod dir_remover;
pub mod fsutil;
mod parallel;
mod reader_at;
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
pub(crate) mod sys;

pub use dir_remover::{is_partially_removed_dir, must_remove_dir, must_stop_dir_remover};
pub use parallel::{ParallelReaderAtOpener, must_close_parallel};
pub use reader_at::{MustReadAtCloser, ReaderAt};

/// `lib/fs/fscore`, implemented in `esm_runtime`.
pub mod fscore {
    pub use esm_runtime::fscore::{get_filepath, is_http_url, read_file_or_http, read_password_from_file_or_http};

    #[cfg(test)]
    mod tests {
        #[test]
        fn is_http_url() {
            for (s, want) in [
                ("http://isvalid:8000/filepath", true),
                ("https://isvalid:8000/filepath", true),
                ("tcp://notvalid:8000/filepath", false),
                ("0/filepath", false),
                ("filepath.extension", false),
            ] {
                assert_eq!(super::is_http_url(s), want, "{s:?}");
            }
        }
    }
}

/// `filepath.Dir`: unlike `Path::parent`, the directory of a bare file name is `.`.
fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        Some(_) => Path::new("."),
        None => path,
    }
}

/// Fsyncs `path` and its parent directory, so that `path` survives an unclean shutdown.
pub fn must_sync_path_and_parent_dir(path: impl AsRef<Path>) {
    let path = path.as_ref();
    must_sync_path(path);
    must_sync_path(parent_dir(path));
}

/// Fsyncs the contents of the file or directory at `path`.
pub fn must_sync_path(path: impl AsRef<Path>) {
    let path = path.as_ref();
    if fsutil::is_fsync_disabled() {
        // Just check that the path exists.
        if !is_path_exist(path) {
            panicf!("FATAL: cannot fsync missing {path:?}");
        }
        return;
    }
    if let Err(e) = sys::sync(path) {
        panicf!("FATAL: cannot flush {path:?} to storage: {e}");
    }
}

/// Writes `data` to `path` and fsyncs the file, but not its directory.
///
/// The file may be left incomplete on a crash; see [`must_write_atomic`].
pub fn must_write_sync(path: impl AsRef<Path>, data: &[u8]) {
    let mut f = filestream::Writer::must_create(path.as_ref(), false);
    must_write_data(&mut f, data);
    f.must_close();
}

static TMP_FILE_NUM: AtomicU64 = AtomicU64::new(0);

/// Writes `data` to `path` so that the file is either fully written or not written at all,
/// and survives a crash once this returns.
///
/// An existing file is replaced atomically if `can_overwrite`, else this panics. Must not be
/// called concurrently with the same `path`.
pub fn must_write_atomic(path: impl AsRef<Path>, data: &[u8], can_overwrite: bool) {
    let path = path.as_ref();
    if is_path_exist(path) && !can_overwrite {
        panicf!("FATAL: cannot create file {path:?}, since it already exists");
    }
    let n = TMP_FILE_NUM.fetch_add(1, Ordering::Relaxed) + 1;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp.{n}"));
    let tmp = PathBuf::from(tmp);
    must_write_sync(&tmp, data);
    // The temporary file is kept on errors, for investigation.
    if let Err(e) = std::fs::rename(&tmp, path) {
        panicf!("FATAL: cannot move temporary file {tmp:?} to {path:?}: {e}");
    }
    // The directory must be synced too, so that the file is guaranteed to appear in it.
    must_sync_path(parent_dir(path));
}

/// Whether `name` is a temporary file of [`must_write_atomic`].
pub fn is_temporary_file_name(name: &str) -> bool {
    let head = name.trim_end_matches(|c: char| c.is_ascii_digit());
    head.len() < name.len() && head.ends_with(".tmp.")
}

/// Creates the directory if it is missing. The caller syncs the parent directory.
pub fn must_mkdir_if_not_exist(path: impl AsRef<Path>) {
    if !is_path_exist(path.as_ref()) {
        mkdir_all(path.as_ref());
    }
}

/// Creates the directory, which must not exist. The caller syncs the parent directory.
pub fn must_mkdir_fail_if_exist(path: impl AsRef<Path>) {
    let path = path.as_ref();
    if is_path_exist(path) {
        panicf!("FATAL: the {path:?} already exists");
    }
    mkdir_all(path);
}

fn mkdir_all(path: &Path) {
    if let Err(e) = sys::mkdir_all(path) {
        panicf!("FATAL: cannot create directory: {path:?}: {e}");
    }
}

/// Closes `f`, panicking on errors which dropping it would ignore.
pub fn must_close(f: File) {
    if let Err(e) = sys::close(f) {
        panicf!("FATAL: cannot close file: {e}");
    }
}

/// The size of the file at `path`.
pub fn must_file_size(path: impl AsRef<Path>) -> u64 {
    let path = path.as_ref();
    let meta = std::fs::metadata(path).unwrap_or_else(|e| panicf!("FATAL: cannot stat {path:?}: {e}"));
    if meta.is_dir() {
        panicf!("FATAL: {path:?} must be a file, not a directory");
    }
    meta.len()
}

/// Whether `name` is the name of an entry of a directory, so that joining it to the path of the
/// directory leads to this entry. An absolute name would replace the path, and `..` leave it.
pub fn is_entry_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    let first = components.next();
    // The comparison finds what `components` drops, such as a trailing `/`.
    matches!(first, Some(Component::Normal(n)) if n == name) && components.next().is_none()
}

/// Whether something exists at `path`, following symlinks.
pub fn is_path_exist(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    match std::fs::metadata(path) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panicf!("FATAL: cannot stat {path:?}: {e}"),
    }
}

/// The entries of `dir`, sorted by name.
pub fn must_read_dir(dir: impl AsRef<Path>) -> Vec<DirEntry> {
    let dir = dir.as_ref();
    let entries = std::fs::read_dir(dir).and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>());
    let mut entries = entries.unwrap_or_else(|e| panicf!("FATAL: cannot read directory contents: {dir:?}: {e}"));
    entries.sort_by_key(DirEntry::file_name);
    entries
}

/// Removes a file or an empty directory. Use [`must_remove_dir`] for non-empty directories.
pub fn must_remove_path(path: impl AsRef<Path>) {
    let path = path.as_ref();
    if let Err(e) = remove_path(path) {
        panicf!("FATAL: cannot remove {path:?}: {e}");
    }
}

/// Removes a file or a symlink, also one to a directory.
pub fn remove_file_or_link(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    #[cfg(windows)]
    if std::fs::symlink_metadata(path)
        .is_ok_and(|meta| std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type()))
    {
        return std::fs::remove_dir(path);
    }
    std::fs::remove_file(path)
}

/// `os.Remove`.
fn remove_path(path: &Path) -> std::io::Result<()> {
    remove_file_or_link(path).or_else(|e| match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir(path),
        _ => Err(e),
    })
}

/// `os.RemoveAll`: a missing path isn't an error.
fn remove_all(path: &Path) -> std::io::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => remove_file_or_link(path),
        Err(e) => Err(e),
    };
    result.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// Removes the contents of `dir` if it exists, but not `dir` itself, which may be a mount point.
pub fn must_remove_dir_contents(dir: impl AsRef<Path>) {
    let dir = dir.as_ref();
    if !is_path_exist(dir) {
        return;
    }
    for entry in must_read_dir(dir) {
        let path = entry.path();
        if let Err(e) = remove_all(&path) {
            panicf!("FATAL: cannot remove {path:?}: {e}");
        }
    }
    must_sync_path(dir);
}

/// Whether the entry is a directory or a symlink.
pub fn is_dir_or_symlink(entry: &DirEntry) -> bool {
    entry.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink())
}

/// Hard links all the files of `src_dir` into `dst_dir`. The caller syncs the parent of `dst_dir`.
pub fn must_hard_link_files(src_dir: impl AsRef<Path>, dst_dir: impl AsRef<Path>) {
    let dst_dir = dst_dir.as_ref();
    mkdir_all(dst_dir);
    for entry in must_read_dir(src_dir).iter().filter(|e| !is_dir_or_symlink(e)) {
        if let Err(e) = std::fs::hard_link(entry.path(), dst_dir.join(entry.file_name())) {
            panicf!("FATAL: cannot link files: {:?}: {e}", entry.path());
        }
    }
    must_sync_path(dst_dir);
}

/// Creates a relative symlink to `src` at `dst`. The caller syncs the parent of `dst`.
///
/// Go panics on errors. On Windows ordinary users can't create symlinks by default, so a request for a snapshot
/// would end the process.
pub fn symlink_relative(src: impl AsRef<Path>, dst: impl AsRef<Path>) -> anyhow::Result<()> {
    let (src, dst) = (src.as_ref(), dst.as_ref());
    let Some(relative) = relative_path(parent_dir(dst), src) else {
        panicf!("FATAL: cannot make relative path for srcPath={src:?}");
    };
    sys::symlink_dir(&relative, dst).with_context(|| format!("cannot make a symlink: {dst:?}"))
}

/// `filepath.Rel`. `None` if `base` can't be related to `target` lexically.
fn relative_path(base: &Path, target: &Path) -> Option<PathBuf> {
    fn clean(p: &Path) -> Vec<Component<'_>> {
        let mut out = Vec::new();
        for c in p.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir if matches!(out.last(), Some(Component::Normal(_))) => _ = out.pop(),
                c => out.push(c),
            }
        }
        out
    }
    let (base_parts, target_parts) = (clean(base), clean(target));
    if base.is_absolute() != target.is_absolute() {
        return None;
    }
    let common = base_parts.iter().zip(&target_parts).take_while(|(a, b)| a == b).count();
    if base_parts[common..].contains(&Component::ParentDir) {
        return None;
    }
    let mut out: PathBuf = base_parts[common..].iter().map(|_| "..").collect();
    out.extend(&target_parts[common..]);
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    Some(out)
}

/// Copies the regular files of `src` into `dst`. The caller syncs the parent of `dst`.
pub fn must_copy_directory(src: impl AsRef<Path>, dst: impl AsRef<Path>) {
    let dst = dst.as_ref();
    mkdir_all(dst);
    for entry in must_read_dir(src) {
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            must_copy_file(entry.path(), dst.join(entry.file_name()));
        }
    }
    must_sync_path(dst);
}

/// Copies `src` to `dst` and fsyncs `dst`.
pub fn must_copy_file(src: impl AsRef<Path>, dst: impl AsRef<Path>) {
    let (src, dst) = (src.as_ref(), dst.as_ref());
    let mut from = File::open(src).unwrap_or_else(|e| panicf!("FATAL: cannot open srcPath: {src:?}: {e}"));
    let mut to = File::create(dst).unwrap_or_else(|e| panicf!("FATAL: cannot create dstPath: {dst:?}: {e}"));
    if let Err(e) = std::io::copy(&mut from, &mut to) {
        panicf!("FATAL: cannot copy {src:?} to {dst:?}: {e}");
    }
    must_sync_path(dst);
    must_close(to);
    must_close(from);
}

/// Fills `data` from `r`. Leaves it untouched at the end of the stream, and panics on a short read.
pub fn must_read_data(r: &mut (impl ReadCloser + ?Sized), data: &mut [u8]) {
    let mut n = 0;
    while n < data.len() {
        match r.read(&mut data[n..]) {
            Ok(0) if n == 0 => return,
            Ok(0) => panicf!(
                "FATAL: cannot read {} bytes from {}; read only {n} bytes; error: unexpected EOF",
                data.len(),
                r.path().display()
            ),
            Ok(read) => n += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => panicf!(
                "FATAL: cannot read {} bytes from {}; read only {n} bytes; error: {e}",
                data.len(),
                r.path().display()
            ),
        }
    }
}

/// Writes all of `data` to `w`.
pub fn must_write_data(w: &mut (impl WriteCloser + ?Sized), data: &[u8]) {
    if data.is_empty() {
        return;
    }
    if let Err(e) = w.write_all(data) {
        panicf!("FATAL: cannot write {} bytes to {}: {e}", data.len(), w.path().display());
    }
}

/// The name of the file created by [`must_create_flock_file`].
pub const FLOCK_FILENAME: &str = "flock.lock";

/// Takes an exclusive lock on `dir`, which lasts as long as the returned file is open.
pub fn must_create_flock_file(dir: impl AsRef<Path>) -> File {
    let dir = dir.as_ref();
    let path = dir.join(FLOCK_FILENAME);
    let locked =
        File::create(&path).map_err(|e| format!("cannot create lock file {path:?}: {e}")).and_then(|f| {
            match f.try_lock() {
                Ok(()) => Ok(f),
                Err(e) => Err(format!("cannot acquire lock on file {path:?}: {e}")),
            }
        });
    locked.unwrap_or_else(|e| {
        panicf!("FATAL: cannot create lock file: {e}; make sure a single process has exclusive access to {dir:?}")
    })
}

#[derive(Clone, Copy)]
struct DiskSpace {
    updated_secs: u64,
    total: u64,
    free: u64,
}

/// The disk space at `path`, cached for 2 seconds.
fn disk_space(path: &Path) -> DiskSpace {
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, DiskSpace>>> = LazyLock::new(Default::default);
    let mut cache = CACHE.lock();
    let now = clock::now_secs();
    if let Some(&e) = cache.get(path)
        && now.saturating_sub(e.updated_secs) < 2
    {
        return e;
    }
    let space = sys::disk_space(path);
    let (total, free) = space.unwrap_or_else(|e| panicf!("FATAL: cannot determine free disk space on {path:?}: {e}"));
    let e = DiskSpace { updated_secs: now, total, free };
    cache.insert(path.to_owned(), e);
    e
}

/// The free space of the file system at `path`, available to unprivileged users.
pub fn must_get_free_space(path: impl AsRef<Path>) -> u64 {
    disk_space(path.as_ref()).free
}

/// The capacity of the file system at `path`.
pub fn must_get_total_space(path: impl AsRef<Path>) -> u64 {
    disk_space(path.as_ref()).total
}

/// Exposes the `vm_fs_info` metric for `path`.
pub fn register_path_fs_metrics(path: &str) {
    let fs_type = sys::fs_type(Path::new(path));
    let name = format!("vm_fs_info{{path={}, fs_type={}}}", quote(path), quote(fs_type));
    metrics::get_or_create_gauge(&name, || 1.0);
}

#[cfg(test)]
mod tests;
