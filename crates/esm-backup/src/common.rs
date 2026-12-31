//! `lib/backup/common`: the parts of a backup and the interfaces of filesystems.
use std::any::Any;
use std::collections::HashSet;
use std::fmt::{self, Write as _};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use esm_runtime::flag;

use crate::filepath::{base, clean, join};

flag!(pub DELETE_ALL_OBJECT_VERSIONS: bool, "deleteAllObjectVersions", false,
    "Whether to prune previous object versions when deleting an object. By default, when object storage has versioning enabled deleting the file removes only current version. This option forces removal of all previous versions. See: https://docs.victoriametrics.com/victoriametrics/vmbackup/#permanent-deletion-of-objects-in-s3-compatible-storages");

/// A remote origin filesystem.
///
/// This filesystem is used for performing server-side file copies
/// instead of uploading data from local filesystem.
///
/// `Display` gives its human-readable representation.
pub trait OriginFs: Any + fmt::Display + Send + Sync {
    /// Must be called when the filesystem is no longer needed.
    fn must_stop(&self);

    /// Returns all the parts.
    fn list_parts(&self) -> Result<Vec<Part>>;

    /// The filesystem as a remote one, if it is.
    fn as_remote(&self) -> Option<&dyn RemoteFs> {
        None
    }
}

/// A filesystem where backups are stored.
///
/// The file paths must use `/` as directory delimiters.
pub trait RemoteFs: OriginFs {
    /// Deletes part `p`.
    fn delete_part(&self, p: &Part) -> Result<()>;

    /// Recursively removes empty directories.
    fn remove_empty_dirs(&self) -> Result<()>;

    /// Copies part `p` from `src` on the server side.
    fn copy_part(&self, src: &dyn OriginFs, p: &Part) -> Result<()>;

    /// Downloads part `p` to `w`.
    fn download_part(&self, p: &Part, w: &mut dyn Write) -> Result<()>;

    /// Uploads part `p` from `r`.
    fn upload_part(&self, p: &Part, r: &mut dyn Read) -> Result<()>;

    /// Deletes the file at `file_path`.
    fn delete_file(&self, file_path: &str) -> Result<()>;

    /// Creates the file at `file_path` and puts `data` into it.
    fn create_file(&self, file_path: &str, data: &[u8]) -> Result<()>;

    /// Whether `file_path` exists.
    fn has_file(&self, file_path: &str) -> Result<bool>;

    /// Returns the contents of the file at `file_path`.
    fn read_file(&self, file_path: &str) -> Result<Vec<u8>>;
}

/// The maximum size for each part.
///
/// It reduces bandwidth usage during retries on network errors when transferring multi-TB files.
pub const MAX_PART_SIZE: u64 = 1024 * 1024 * 1024;

/// An atomic unit for transfer during backup / restore.
///
/// Each source file can be split into parts with up to [`MAX_PART_SIZE`] sizes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// The path to the file for backup, with `/` as directory separator.
    pub path: String,
    /// The size of the whole file for the given part.
    pub file_size: u64,
    /// The offset in the file to backup.
    pub offset: u64,
    /// The size of the part to backup starting from `offset`.
    pub size: u64,
    /// The actual size of the part.
    ///
    /// The part is considered broken if it isn't equal to `size`.
    /// Such a part must be removed from remote storage.
    pub actual_size: u64,
    /// The md5 sum of the part contents. Empty if unknown. It is used only for mutable files.
    pub md5: Vec<u8>,
}

/// Formats the part in a human-readable way.
impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Part { path, file_size, offset, size, .. } = self;
        write!(f, "part{{path: {path:?}, file_size: {file_size}, offset: {offset}, size: {size}}}")
    }
}

/// Splits `dir/<16 hex digits>_<16 hex digits>_<16 hex digits>`.
fn split_part_name(remote_path: &str) -> Option<(&str, [u64; 3])> {
    // Like `.` in Go's regexp.
    if remote_path.contains('\n') {
        return None;
    }
    let (dir, name) = remote_path.rsplit_once(['/', '\\'])?;
    let mut fields = name.split('_').map(|s| {
        let is_hex = s.len() == 16 && s.bytes().all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c));
        is_hex.then(|| u64::from_str_radix(s, 16).ok()).flatten()
    });
    let sizes = [fields.next()??, fields.next()??, fields.next()??];
    (!dir.is_empty() && fields.next().is_none()).then_some((dir, sizes))
}

impl Part {
    /// Returns a string, which uniquely identifies the part.
    fn key(&self) -> String {
        static UNIQUE_KEY_ID: AtomicU64 = AtomicU64::new(0);
        let is_mutable = self.is_mutable();
        if is_mutable && self.md5.is_empty() {
            // Mutable files may change without changing size, so they are copied on every run if their md5 is unknown.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5005
            return format!("unique-{:016X}", UNIQUE_KEY_ID.fetch_add(1, Ordering::Relaxed) + 1);
        }
        // Do not use file_size in the key, since it cannot be properly initialized when resuming the restore for a
        // partially restored file.
        let mut key = format!("{}{:016X}{:016X}{:016X}", self.path, self.offset, self.size, self.actual_size);
        // Do not use md5 for other files: they never change, and md5 is often missing (large or local parts), which
        // would force re-copying.
        if is_mutable {
            for b in &self.md5 {
                let _ = write!(key, "{b:02x}");
            }
        }
        key
    }

    /// Returns true if the part belongs to a file which may be rewritten in place.
    pub fn is_mutable(&self) -> bool {
        matches!(base(&self.path), "parts.json" | "appliedRetention.txt")
    }

    /// Returns remote path for the part and the given prefix.
    pub fn remote_path(&self, prefix: &str) -> String {
        format!("{}/{}/{}", prefix.trim_end_matches('/'), self.path, self.remote_name())
    }

    /// The name of the remote file with the part.
    pub(crate) fn remote_name(&self) -> String {
        format!("{:016X}_{:016X}_{:016X}", self.file_size, self.offset, self.size)
    }

    /// Returns local path for the part at the given dir.
    pub fn local_path(&self, dir: &str) -> String {
        join(dir, &self.path)
    }

    /// Parses the part from `remote_path`. Returns `None` if it isn't a path of a part.
    pub fn parse_from_remote_path(remote_path: &str) -> Option<Part> {
        let (path, [file_size, offset, size]) = split_part_name(remote_path)?;
        Some(Part { path: path.trim_start_matches('/').to_owned(), file_size, offset, size, ..Part::default() })
    }

    /// Returns true if the part's local path resolves inside `dir`.
    ///
    /// It resolves `../../` sequences and prevents path traversal outside `dir`.
    pub fn is_local_path_inside_dir(&self, dir: &str) -> bool {
        let dir = clean(dir);
        dir.ends_with('/') || self.local_path(&dir).strip_prefix(&dir).is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Sorts `parts` by path and offset.
pub fn sort_parts(parts: &mut [Part]) {
    parts.sort_by(|a, b| a.path.cmp(&b.path).then(a.offset.cmp(&b.offset)));
}

/// Returns a - b.
pub fn parts_difference(a: &[Part], b: &[Part]) -> Vec<Part> {
    let keys: HashSet<String> = b.iter().map(Part::key).collect();
    a.iter().filter(|p| !keys.contains(&p.key())).cloned().collect()
}

/// Returns the parts of `b` which are in `a` too.
pub fn parts_intersect(a: &[Part], b: &[Part]) -> Vec<Part> {
    let keys: HashSet<String> = a.iter().map(Part::key).collect();
    b.iter().filter(|p| keys.contains(&p.key())).cloned().collect()
}

#[cfg(test)]
mod tests;
