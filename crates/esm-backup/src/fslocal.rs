//! `lib/backup/fslocal`: the local filesystem which backups are made from and restored to.
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_fs::filestream;
use esm_runtime::{fatalf, infof, os, panicf};

use crate::common::{MAX_PART_SIZE, Part};
use crate::filepath::clean;
use crate::fscommon::{calc_md5, list_files, mkdir_all_for, remove_empty_dirs};

mod bandwidth_limiter;
mod prealloc;

use bandwidth_limiter::{BandwidthLimiter, LimitedReader, LimitedWriter};
use prealloc::{CAN_PREALLOCATE, preallocate_file};

/// Local filesystem.
///
/// Backups are made from local fs.
/// Data is restored from backups to local fs.
pub struct Fs {
    /// A path to local directory to work with.
    pub dir: String,
    /// Whether to write into `.tmp` files, which [`finalize_file`](Self::finalize_file) renames.
    pub use_tmp_files: bool,
    limiter: Option<Arc<BandwidthLimiter>>,
}

/// Returns user-readable representation for the fs.
impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fslocal {:?}", self.dir)
    }
}

/// A destination of a part. The data isn't complete before a successful [`close`](Self::close).
pub trait PartWriter: Write + Send {
    fn close(self: Box<Self>) -> Result<()>;
}

impl Fs {
    /// `max_bytes_per_second` is the maximum bandwidth usage during backups or restores. There is no limit if it
    /// isn't positive.
    pub fn new(dir: &str, max_bytes_per_second: isize) -> Result<Fs> {
        let limit = usize::try_from(max_bytes_per_second).unwrap_or(0);
        let limiter = if limit > 0 { Some(Arc::new(BandwidthLimiter::new(limit)?)) } else { None };
        Ok(Fs { dir: clean(dir), use_tmp_files: false, limiter })
    }

    /// Returns all the parts for fs.
    pub fn list_parts(&self) -> Result<Vec<Part>> {
        match fs::metadata(&self.dir) {
            // Return empty part list for non-existing directory.
            // The directory will be created later.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            result => result.with_context(|| format!("stat {}", self.dir))?,
        };
        let mut parts = Vec::new();
        let prefix = format!("{}/", self.dir.trim_end_matches('/'));
        for file in list_files(&self.dir)? {
            let Some(path) = file.strip_prefix(&prefix) else {
                panicf!("BUG: unexpected prefix for file {:?}; want {:?}", file, prefix)
            };
            let file_size = fs::metadata(&file).with_context(|| format!("cannot stat {file:?}"))?.len();
            if file_size == 0 {
                parts.push(Part { path: path.to_owned(), ..Part::default() });
            }
            let mut offset = 0;
            while offset < file_size {
                let size = (file_size - offset).min(MAX_PART_SIZE);
                let mut p =
                    Part { path: path.to_owned(), file_size, offset, size, actual_size: size, ..Part::default() };
                if p.is_mutable() {
                    p.md5 = calc_md5(&file)?;
                }
                parts.push(p);
                offset += size;
            }
        }
        Ok(parts)
    }

    /// Returns a reader for the given part `p` located in fs.
    pub fn new_reader(&self, p: &Part) -> Result<Box<dyn Read + Send>> {
        let path = self.path(p);
        // The reader panics if it can't open the file.
        File::open(&path).with_context(|| format!("cannot open {:?} at {:?}", p.path, self.dir))?;
        let r = filestream::Reader::open_at(&path, p.offset, true)
            .with_context(|| format!("cannot open {:?} at {:?}", p.path, self.dir))?;
        let r = r.take(p.size);
        Ok(match &self.limiter {
            Some(limiter) => Box::new(LimitedReader { r, limiter: Arc::clone(limiter) }),
            None => Box::new(r),
        })
    }

    /// Returns a writer that writes directly to the underlying file without buffering, enabling large IO sizes from
    /// the caller. With preallocation, writes go to a `.tmp` file that must be finalized with
    /// [`finalize_file`](Self::finalize_file).
    pub fn new_direct_writer(&self, p: &Part) -> Result<Box<dyn PartWriter>> {
        self.check_inside_dir(p);
        let path = self.write_path(p);
        mkdir_all_for(&path)?;
        let mut file = open_for_write(&path).with_context(|| format!("cannot open file {path:?}"))?;
        file.seek(SeekFrom::Start(p.offset))
            .with_context(|| format!("cannot seek to offset {} in {path:?}", p.offset))?;
        let w = DirectWriter { file, left: p.size };
        Ok(match &self.limiter {
            Some(limiter) => Box::new(LimitedWriter { w, limiter: Arc::clone(limiter) }),
            None => Box::new(w),
        })
    }

    /// Pre-allocates disk space for the file being written.
    pub fn preallocate_file(&self, p: &Part) -> Result<()> {
        self.check_inside_dir(p);
        let path = self.write_path(p);
        mkdir_all_for(&path)?;
        preallocate_file(&path, p.file_size)
    }

    /// Syncs the completed file to disk. With preallocation, it first renames the `.tmp` file to its final path.
    pub fn finalize_file(&self, p: &Part) -> Result<()> {
        let final_path = self.path(p);
        let tmp_path = self.write_path(p);
        if tmp_path != final_path {
            fs::rename(&tmp_path, &final_path)
                .with_context(|| format!("cannot rename {tmp_path:?} to {final_path:?}"))?;
        }
        // Windows flushes only files which are open for writing.
        let f = File::options().read(true).write(cfg!(windows)).open(&final_path);
        let f = f.with_context(|| format!("cannot open {final_path:?} for fsync"))?;
        f.sync_all().with_context(|| format!("cannot fsync {final_path:?}"))
    }

    /// Removes leftover `.tmp` files from interrupted restores.
    ///
    /// On platforms without preallocation this is a no-op.
    pub fn cleanup_tmp_files(&self) -> Result<()> {
        if !CAN_PREALLOCATE || !fs::exists(&self.dir)? {
            return Ok(());
        }
        remove_tmp_files(self.dir.as_ref())
    }

    /// Deletes the given `path` from fs and returns the size for the deleted file.
    ///
    /// The path must have `/` directory separators.
    pub fn delete_path(&self, path: &str) -> Result<u64> {
        let full_path = self.path(&Part { path: path.to_owned(), ..Part::default() });
        let size = match fs::metadata(&full_path) {
            Ok(info) => info.len(),
            // The file could be deleted earlier via symlink.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e).with_context(|| format!("cannot stat {path:?} at {full_path:?}")),
        };
        fs::remove_file(&full_path).with_context(|| format!("cannot remove {full_path:?}"))?;
        Ok(size)
    }

    /// Recursively removes all the empty directories in fs.
    pub fn remove_empty_dirs(&self) -> Result<()> {
        remove_empty_dirs(&self.dir)
    }

    fn check_inside_dir(&self, p: &Part) {
        if !p.is_local_path_inside_dir(&self.dir) {
            fatalf!("BUG: part file {} would be written outside storage directory {}", p.path, self.dir);
        }
    }

    fn path(&self, p: &Part) -> String {
        p.local_path(&self.dir)
    }

    fn write_path(&self, p: &Part) -> String {
        let path = self.path(p);
        if CAN_PREALLOCATE && self.use_tmp_files { path + ".tmp" } else { path }
    }
}

fn open_for_write(path: &str) -> io::Result<File> {
    os::set_mode(OpenOptions::new().write(true).create(true).truncate(false), 0o600).open(path)
}

fn remove_tmp_files(dir: &std::path::Path) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("cannot open directory {dir:?}"))? {
        let entry = entry.with_context(|| format!("cannot read directory contents in {dir:?}"))?;
        let path = entry.path();
        if entry.file_type().with_context(|| format!("cannot stat {path:?}"))?.is_dir() {
            remove_tmp_files(&path)?;
        } else if path.as_os_str().as_encoded_bytes().ends_with(b".tmp") {
            infof!("removing incomplete temporary file {:?}", path);
            fs::remove_file(&path).with_context(|| format!("cannot remove {path:?}"))?;
        }
    }
    Ok(())
}

struct DirectWriter {
    file: File,
    left: u64,
}

impl Write for DirectWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.left {
            let (got, want) = (buf.len(), self.left);
            return Err(io::Error::other(format!("too much data written; got {got} bytes; want {want} bytes")));
        }
        let n = self.file.write(buf)?;
        self.left -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl PartWriter for DirectWriter {
    fn close(self: Box<Self>) -> Result<()> {
        if self.left != 0 {
            bail!("missing data writes for {} bytes", self.left);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
