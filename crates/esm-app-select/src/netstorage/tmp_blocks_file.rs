//! `tmp_blocks_file.go`: a temporary buffer for block references, which spills to disk.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use esm_fs::fs::{self, MustReadAtCloser, ReaderAt};
use esm_runtime::flagutil::Bytes;
use esm_runtime::metrics::{self, Init};
use esm_runtime::{counter, flag, inventory, memory, os, panicf};
use esm_util::bytesutil::resize_no_copy_may_overallocate;
use parking_lot::RwLock;

use crate::metric::summary;

flag!(TMP_BUF_SIZE: Bytes, "search.inmemoryBufSizeBytes", Bytes::new(0),
    "Size for in-memory data blocks used during processing search requests. By default, the size is automatically calculated based on available memory. Adjust this flag value if you observe that vm_tmp_blocks_max_inmemory_file_size_bytes metric constantly shows much higher values than vm_tmp_blocks_inmemory_file_size_bytes. See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/6851");

counter!(TMP_BLOCKS_FILES_CREATED, "vm_tmp_blocks_files_created_total");
summary!(TMP_BUF_SIZE_SUMMARY, "vm_tmp_blocks_inmemory_file_size_bytes");
inventory::submit! { Init(|| {
    metrics::register_gauge("vm_tmp_blocks_max_inmemory_file_size_bytes", || max_inmemory_tmp_blocks_file() as f64);
}) }

pub(super) static TMP_BLOCKS_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Initializes the directory for temporary search results, removing the results left there.
///
/// The system directory for temporary files is used if `tmp_dir_path` is empty.
pub fn init_tmp_blocks_dir(tmp_dir_path: &str) {
    let base = if tmp_dir_path.is_empty() { std::env::temp_dir() } else { PathBuf::from(tmp_dir_path) };
    let dir = base.join("searchResults");
    fs::must_remove_dir_contents(&dir);
    fs::must_mkdir_if_not_exist(&dir);
    metrics::get_or_create_gauge("vm_tmp_blocks_files_directory_free_bytes", || {
        TMP_BLOCKS_DIR.read().as_ref().map_or(0.0, |dir| fs::must_get_free_space(dir) as f64)
    });
    *TMP_BLOCKS_DIR.write() = Some(dir);
}

/// The maximum size of a [`TmpBlocksFile`] kept in memory.
pub(super) fn max_inmemory_tmp_blocks_file() -> usize {
    match usize::try_from(TMP_BUF_SIZE.get().int_n()) {
        Ok(n) if n > 0 => n,
        _ => (memory::allowed() / 1024).clamp(64 * 1024, 4 * 1024 * 1024),
    }
}

/// Creates a file without a name, so it disappears when it is closed, even by a crash.
fn create_unlinked_file(dir: &Path) -> Result<(PathBuf, File)> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let path = dir.join(format!("{}-{}", std::process::id(), NEXT_ID.fetch_add(1, Ordering::Relaxed)));
    let create = || {
        let file = os::set_mode(OpenOptions::new().read(true).write(true).create_new(true), 0o600).open(&path)?;
        std::fs::remove_file(&path)?;
        std::io::Result::Ok(file)
    };
    let file = create().with_context(|| format!("cannot create temporary blocks file at {dir:?}"))?;
    Ok((path, file))
}

/// Append-only data, which is held in memory unless it is big. [`Self::finalize`] must be called
/// between the writes and the reads.
pub(super) struct TmpBlocksFile {
    /// The data which isn't in the file.
    buf: Vec<u8>,
    max_buf_size: usize,
    file: Option<(PathBuf, File)>,
    /// The finalized `file`.
    reader: Option<ReaderAt>,
    len: u64,
}

impl TmpBlocksFile {
    pub(super) fn new() -> Self {
        Self::with_max_buf_size(max_inmemory_tmp_blocks_file())
    }

    fn with_max_buf_size(max_buf_size: usize) -> Self {
        Self { buf: Vec::new(), max_buf_size, file: None, reader: None, len: 0 }
    }

    /// The number of bytes written.
    pub(super) fn len(&self) -> u64 {
        self.len
    }

    /// Appends `b`. The data mustn't be used after an error, which may be caused by the lack of disk space.
    pub(super) fn write(&mut self, b: &[u8]) -> Result<()> {
        self.len += b.len() as u64;
        if self.buf.len() + b.len() > self.max_buf_size {
            self.flush()?;
        }
        self.buf.extend_from_slice(b);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        let (path, file) = match &mut self.file {
            Some(file) => file,
            None => {
                let dir = TMP_BLOCKS_DIR.read().clone().unwrap_or_else(std::env::temp_dir);
                let file = create_unlinked_file(&dir)?;
                TMP_BLOCKS_FILES_CREATED.inc();
                self.file.insert(file)
            }
        };
        file.write_all(&self.buf).with_context(|| format!("cannot write block to {path:?}"))?;
        self.buf.clear();
        Ok(())
    }

    /// Prepares the data for reading.
    pub(super) fn finalize(&mut self) -> Result<()> {
        if self.file.is_none() {
            return Ok(());
        }
        self.flush()?;
        self.buf = Vec::new();
        if let Some((path, file)) = self.file.take() {
            let mut r = ReaderAt::from_file(path, file);
            // This reduces the number of disk seeks, which is important for HDDs.
            r.must_fadvise_sequential_read(true);
            r.set_use_local_stats();
            self.reader = Some(r);
        }
        Ok(())
    }

    /// Returns `len` bytes at `offset`. `buf` holds them if they are read from the file.
    pub(super) fn must_read_at<'a>(&'a self, buf: &'a mut Vec<u8>, offset: u64, len: usize) -> &'a [u8] {
        if self.file.is_some() {
            panicf!("BUG: reading {} bytes at offset {} before finalizing the temporary blocks file", len, offset);
        }
        match &self.reader {
            Some(r) => {
                resize_no_copy_may_overallocate(buf, len);
                r.must_read_at(buf, offset);
                buf
            }
            None => &self.buf[offset as usize..offset as usize + len],
        }
    }
}

impl Drop for TmpBlocksFile {
    fn drop(&mut self) {
        TMP_BUF_SIZE_SUMMARY.update(self.len as f64);
    }
}

/// Held by the tests which set or use [`TMP_BLOCKS_DIR`].
#[cfg(test)]
pub(super) static TMP_BLOCKS_DIR_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn check(max_buf_size: usize, in_memory: bool) {
        let mut tbf = TmpBlocksFile::with_max_buf_size(max_buf_size);
        let chunks: Vec<Vec<u8>> = (0..100u8).map(|i| vec![i; 1 + usize::from(i) * 7 % 90]).collect();
        chunks.iter().for_each(|c| tbf.write(c).unwrap());
        tbf.finalize().unwrap();
        assert_eq!(tbf.reader.is_none(), in_memory);
        let (mut offset, mut buf) = (0, Vec::new());
        for c in &chunks {
            assert_eq!(tbf.must_read_at(&mut buf, offset, c.len()), c);
            offset += c.len() as u64;
        }
        assert_eq!(tbf.len(), offset);
    }

    #[test]
    fn reads_back_from_memory_and_file() {
        let _lock = TMP_BLOCKS_DIR_TEST_LOCK.lock();
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("searchResults/stale");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, b"x").unwrap();
        init_tmp_blocks_dir(dir.path().to_str().unwrap());
        assert!(!stale.exists());
        check(1 << 20, true);
        check(1000, false);
        // Every write is flushed.
        check(1, false);
        assert_eq!(std::fs::read_dir(stale.parent().unwrap()).unwrap().count(), 0);
    }

    /// As `os.CreateTemp` does, since the directory is one which every user can read by default.
    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_open_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (_, file) = create_unlinked_file(dir.path()).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}
