//! `lib/filestream`: buffered sequential file IO which can keep data out of the OS page cache.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use parking_lot::Mutex;
use vm_runtime::{clock, counter, flag, float_counter, memory, panicf};

use crate::fs::{fsutil, must_close};

mod parallel;

pub use parallel::{ParallelFileCreator, ParallelFileOpener, ParallelStreamWriter};

flag!(
    DISABLE_FADVISE: bool,
    "filestream.disableFadvise",
    false,
    "Whether to disable fadvise() syscall when reading large data files. The fadvise() syscall prevents from eviction of recently accessed data from OS page cache during background merges and backups. In some rare cases it is better to disable the syscall if it uses too much CPU"
);

const DONT_NEED_BLOCK_SIZE: u64 = 16 * 1024 * 1024;

float_counter!(READ_DURATION, "vm_filestream_read_duration_seconds_total");
counter!(READ_CALLS_BUFFERED, "vm_filestream_buffered_read_calls_total");
counter!(READ_CALLS_REAL, "vm_filestream_real_read_calls_total");
counter!(READ_BYTES_BUFFERED, "vm_filestream_buffered_read_bytes_total");
counter!(READ_BYTES_REAL, "vm_filestream_real_read_bytes_total");
counter!(READERS, "vm_filestream_readers");
float_counter!(WRITE_DURATION, "vm_filestream_write_duration_seconds_total");
counter!(WRITE_CALLS_BUFFERED, "vm_filestream_buffered_write_calls_total");
counter!(WRITE_CALLS_REAL, "vm_filestream_real_write_calls_total");
counter!(WRITTEN_BYTES_BUFFERED, "vm_filestream_buffered_written_bytes_total");
counter!(WRITTEN_BYTES_REAL, "vm_filestream_real_written_bytes_total");
counter!(WRITERS, "vm_filestream_writers");
float_counter!(FSYNC_DURATION, "vm_filestream_fsync_duration_seconds_total");
counter!(FSYNC_CALLS, "vm_filestream_fsync_calls_total");

/// A sequential reader of a part file or of an in-memory part. Dropping it closes it.
pub trait ReadCloser: Read + Send {
    fn path(&self) -> &Path;

    fn must_close(self: Box<Self>) {}
}

/// A sequential writer of a part file or of an in-memory part. Dropping it closes it.
pub trait WriteCloser: Write + Send {
    fn path(&self) -> &Path;

    fn must_close(self: Box<Self>) {}
}

/// Buffers of one size, reused between files.
struct BufferPool {
    size: LazyLock<usize>,
    free: Mutex<Vec<Vec<u8>>>,
}

impl BufferPool {
    /// Idle buffers kept at most.
    const MAX_IDLE: usize = 64;

    const fn new(size: fn() -> usize) -> Self {
        Self { size: LazyLock::new(size), free: Mutex::new(Vec::new()) }
    }

    fn get(&self) -> Vec<u8> {
        self.free.lock().pop().unwrap_or_else(|| vec![0; *self.size])
    }

    fn put(&self, buf: Vec<u8>) {
        let mut free = self.free.lock();
        if !buf.is_empty() && free.len() < Self::MAX_IDLE {
            free.push(buf);
        }
    }
}

static READ_BUFFERS: BufferPool = BufferPool::new(|| (memory::allowed() / 1024 / 64).clamp(4 * 1024, 64 * 1024));
static WRITE_BUFFERS: BufferPool = BufferPool::new(|| (memory::allowed() / 1024 / 8).clamp(4 * 1024, 128 * 1024));

/// Drops the processed data from the page cache, block by block.
struct StreamTracker {
    /// Whether the data must be kept out of the page cache.
    nocache: bool,
    offset: u64,
    length: u64,
}

impl StreamTracker {
    fn new(nocache: bool) -> Self {
        Self { nocache, offset: 0, length: 0 }
    }

    fn advise_dont_need(&mut self, file: &File, n: usize, fdatasync: bool) -> io::Result<()> {
        self.length += n as u64;
        if !self.nocache || self.length < DONT_NEED_BLOCK_SIZE {
            return Ok(());
        }
        let block = self.length - self.length % DONT_NEED_BLOCK_SIZE;
        if fdatasync {
            file.sync_data()?;
        }
        fadvise_dont_need(file, self.offset, block)?;
        self.offset += block;
        self.length -= block;
        Ok(())
    }

    fn close(&self, file: &File) -> io::Result<()> {
        // A zero length means the whole file.
        if self.nocache { fadvise_dont_need(file, 0, 0) } else { Ok(()) }
    }
}

fn fadvise_dont_need(file: &File, offset: u64, len: u64) -> io::Result<()> {
    let (offset, len) = (offset as libc::off_t, len as libc::off_t);
    // SAFETY: the descriptor is owned by `file`.
    match unsafe { libc::posix_fadvise(file.as_raw_fd(), offset, len, libc::POSIX_FADV_DONTNEED) } {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}

/// A buffered file reader.
pub struct Reader {
    path: PathBuf,
    /// `None` once closed.
    file: Option<File>,
    buf: Vec<u8>,
    /// The unread part of `buf`.
    start: usize,
    end: usize,
    tracker: StreamTracker,
}

fn read_real(mut file: &File, p: &mut [u8]) -> io::Result<usize> {
    let start = clock::monotonic_nanos();
    READ_CALLS_REAL.inc();
    let result = file.read(p);
    READ_DURATION.add((clock::monotonic_nanos() - start) as f64 / 1e9);
    if let Ok(n) = result {
        READ_BYTES_REAL.add(n as u64);
    }
    result
}

impl Reader {
    /// Opens the file at `path`. With `nocache` the reader doesn't pollute the OS page cache.
    pub fn must_open(path: impl Into<PathBuf>, nocache: bool) -> Self {
        let path = path.into();
        let file = File::open(&path).unwrap_or_else(|e| panicf!("FATAL: cannot open file: {path:?}: {e}"));
        let nocache = nocache && !*DISABLE_FADVISE.get();
        READERS.inc();
        Self { path, file: Some(file), buf: READ_BUFFERS.get(), start: 0, end: 0, tracker: StreamTracker::new(nocache) }
    }

    /// `OpenReaderAt`: opens the file at `path` positioned at `offset`.
    pub fn open_at(path: impl Into<PathBuf>, offset: u64, nocache: bool) -> anyhow::Result<Self> {
        let r = Self::must_open(path, nocache);
        if let Some(mut file) = r.file.as_ref() {
            let n = file.seek(SeekFrom::Start(offset));
            let n = n.map_err(|e| anyhow::anyhow!("cannot seek to offset={offset} for {:?}: {e}", r.path))?;
            anyhow::ensure!(n == offset, "invalid seek offset for {:?}; got {n}; want {offset}", r.path);
        }
        Ok(r)
    }
}

impl Read for Reader {
    fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
        READ_CALLS_BUFFERED.inc();
        let Some(file) = &self.file else { return Ok(0) };
        if self.start == self.end {
            // Large reads bypass the buffer.
            if p.len() >= self.buf.len() {
                let n = read_real(file, p)?;
                READ_BYTES_BUFFERED.add(n as u64);
                self.tracker.advise_dont_need(file, n, false)?;
                return Ok(n);
            }
            self.end = read_real(file, &mut self.buf)?;
            self.start = 0;
        }
        let n = p.len().min(self.end - self.start);
        p[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
        self.start += n;
        READ_BYTES_BUFFERED.add(n as u64);
        self.tracker.advise_dont_need(file, n, false)?;
        Ok(n)
    }
}

impl ReadCloser for Reader {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let Some(file) = self.file.take() else { return };
        if let Err(e) = self.tracker.close(&file)
            && !std::thread::panicking()
        {
            panicf!("FATAL: cannot close streamTracker for file {:?}: {e}", self.path);
        }
        must_close(file);
        READ_BUFFERS.put(std::mem::take(&mut self.buf));
        READERS.dec();
    }
}

/// A buffered file writer. Closing (dropping) it flushes and fsyncs the file.
pub struct Writer {
    path: PathBuf,
    /// `None` once closed.
    file: Option<File>,
    buf: Vec<u8>,
    len: usize,
    /// The first write error. Like `bufio.Writer`, the writer fails from then on, since
    /// it is unknown how much of the data has reached the file.
    error: Option<(io::ErrorKind, String)>,
    tracker: StreamTracker,
}

/// Writes `data` to `file`, recording a failure in `error`.
fn write_real(mut file: &File, data: &[u8], error: &mut Option<(io::ErrorKind, String)>) -> io::Result<()> {
    let start = clock::monotonic_nanos();
    WRITE_CALLS_REAL.inc();
    let result = file.write_all(data);
    WRITE_DURATION.add((clock::monotonic_nanos() - start) as f64 / 1e9);
    match &result {
        Ok(()) => WRITTEN_BYTES_REAL.add(data.len() as u64),
        Err(e) => *error = Some((e.kind(), e.to_string())),
    }
    result
}

impl Writer {
    fn new(path: PathBuf, file: File, nocache: bool) -> Self {
        WRITERS.inc();
        let tracker = StreamTracker::new(nocache);
        Self { path, file: Some(file), buf: WRITE_BUFFERS.get(), len: 0, error: None, tracker }
    }

    /// Creates or truncates the file at `path`. With `nocache` it doesn't pollute the OS page cache.
    pub fn must_create(path: impl Into<PathBuf>, nocache: bool) -> Self {
        let path = path.into();
        let file = File::create(&path).unwrap_or_else(|e| panicf!("FATAL: cannot create file {path:?}: {e}"));
        Self::new(path, file, nocache)
    }

    /// `OpenWriterAt`: opens or creates the file at `path` for writing at `offset`.
    pub fn open_at(path: impl Into<PathBuf>, offset: u64, nocache: bool) -> anyhow::Result<Self> {
        let path = path.into();
        let mut file = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(&path)?;
        let n = file.seek(SeekFrom::Start(offset));
        let n = n.map_err(|e| anyhow::anyhow!("cannot seek to offset={offset} in {path:?}: {e}"))?;
        anyhow::ensure!(n == offset, "invalid seek offset for {path:?}; got {n}; want {offset}");
        Ok(Self::new(path, file, nocache))
    }

    /// Returns the error which has broken the writer, if any.
    fn check_error(&self) -> io::Result<()> {
        match &self.error {
            Some((kind, message)) => Err(io::Error::new(*kind, message.clone())),
            None => Ok(()),
        }
    }

    fn flush_buffer(&mut self) -> io::Result<()> {
        self.check_error()?;
        if let Some(file) = &self.file
            && self.len > 0
        {
            write_real(file, &self.buf[..self.len], &mut self.error)?;
            self.len = 0;
        }
        Ok(())
    }

    /// Writes the buffered data to the file, and fsyncs it if `sync`.
    pub fn must_flush(&mut self, sync: bool) {
        if let Err(e) = self.flush_buffer() {
            panicf!("FATAL: cannot flush buffered data to file {:?}: {e}", self.path);
        }
        if sync {
            self.sync();
        }
    }

    fn sync(&self) {
        let Some(file) = &self.file else { return };
        if fsutil::is_fsync_disabled() {
            return;
        }
        let start = clock::monotonic_nanos();
        if let Err(e) = file.sync_all() {
            panicf!("FATAL: cannot sync file {:?}: {e}", self.path);
        }
        FSYNC_DURATION.add((clock::monotonic_nanos() - start) as f64 / 1e9);
        FSYNC_CALLS.inc();
    }
}

impl Write for Writer {
    /// Buffers `p` or writes it out; always consumes all of it.
    fn write(&mut self, p: &[u8]) -> io::Result<usize> {
        WRITE_CALLS_BUFFERED.inc();
        self.check_error()?;
        let mut rest = p;
        while rest.len() > self.buf.len() - self.len {
            if self.len == 0 {
                // Large writes bypass the buffer.
                if let Some(file) = &self.file {
                    write_real(file, rest, &mut self.error)?;
                }
                rest = &[];
            } else {
                let n = self.buf.len() - self.len;
                self.buf[self.len..].copy_from_slice(&rest[..n]);
                self.len += n;
                rest = &rest[n..];
                self.flush_buffer()?;
            }
        }
        self.buf[self.len..self.len + rest.len()].copy_from_slice(rest);
        self.len += rest.len();
        WRITTEN_BYTES_BUFFERED.add(p.len() as u64);
        if let Some(file) = &self.file {
            self.tracker.advise_dont_need(file, p.len(), true)?;
        }
        Ok(p.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_buffer()
    }
}

impl WriteCloser for Writer {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if self.file.is_none() {
            return;
        }
        // While unwinding, the file is left as it is rather than risking a double panic.
        if !std::thread::panicking() {
            self.must_flush(true);
        }
        let Some(file) = self.file.take() else { return };
        if let Err(e) = self.tracker.close(&file)
            && !std::thread::panicking()
        {
            panicf!("FATAL: cannot close streamTracker for file {:?}: {e}", self.path);
        }
        must_close(file);
        WRITE_BUFFERS.put(std::mem::take(&mut self.buf));
        WRITERS.dec();
    }
}

impl Reader {
    /// Closes the reader.
    pub fn must_close(self) {}
}

impl Writer {
    /// Flushes, fsyncs and closes the file.
    pub fn must_close(self) {}
}

#[cfg(test)]
mod tests;
