//! The queue in files, split into chunks.
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_fs::filestream::{Reader, Writer};
use esm_fs::fs;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, FloatCounter, get_or_create_counter};
use esm_runtime::{clock, errorf, float_counter, panicf, warnf};
use esm_util::fasttime;

use super::metainfo::{METAINFO_FILENAME, Metainfo};

/// The maximum size of a block the queue can work with.
pub const MAX_BLOCK_SIZE: u64 = 32 * 1024 * 1024;

pub const DEFAULT_CHUNK_FILE_SIZE: u64 = (MAX_BLOCK_SIZE + HEADER_SIZE) * 16;

/// The size of the block length in front of each block.
const HEADER_SIZE: u64 = 8;

/// Smaller files aren't dropped once read, in order to reduce the filesystem load.
const MIN_RESET_SIZE: u64 = 16 * 1024 * 1024;

float_counter!(WRITE_DURATION, "vm_persistentqueue_write_duration_seconds_total");
float_counter!(READ_DURATION, "vm_persistentqueue_read_duration_seconds_total");

/// Adds the time until it is dropped to a counter.
struct Timer(&'static FloatCounter, i64);

impl Timer {
    fn start(counter: &'static FloatCounter) -> Self {
        Self(counter, clock::monotonic_nanos())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.0.add((clock::monotonic_nanos() - self.1) as f64 / 1e9);
    }
}

/// One end of the queue. The offsets count from the creation of the queue; the local offset is in the file.
struct End<T> {
    /// `None` once closed.
    stream: Option<T>,
    path: PathBuf,
    offset: u64,
    local_offset: u64,
}

impl<T> End<T> {
    fn closed() -> Self {
        Self { stream: None, path: PathBuf::new(), offset: 0, local_offset: 0 }
    }

    fn stream(&mut self) -> &mut T {
        match &mut self.stream {
            Some(s) => s,
            None => panicf!("BUG: the persistent queue file {:?} is closed", self.path),
        }
    }

    fn advance(&mut self, n: usize) {
        self.offset += n as u64;
        self.local_offset += n as u64;
    }

    /// Moves to the start of the next chunk, unless it is already at the start of one.
    fn skip_to_chunk(&mut self, chunk_file_size: u64) {
        self.offset = self.offset.next_multiple_of(chunk_file_size);
        self.local_offset = 0;
    }
}

pub struct Queue {
    chunk_file_size: u64,
    max_block_size: u64,
    max_pending_bytes: u64,
    dir: PathBuf,
    name: String,
    flock: Option<File>,
    reader: End<Reader>,
    writer: End<Writer>,
    writer_flushed_offset: u64,
    last_metainfo_flush_time: u64,
    has_data_to_flush: bool,
    blocks_dropped: Arc<Counter>,
    bytes_dropped: Arc<Counter>,
    blocks_written: Arc<Counter>,
    bytes_written: Arc<Counter>,
    blocks_read: Arc<Counter>,
    bytes_read: Arc<Counter>,
}

/// A failure to read a block.
enum ReadError {
    /// The rest of the queue was broken and is skipped.
    EmptyQueue,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for ReadError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

/// `io.ReadFull`
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<()> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    if n == 0 { "EOF" } else { "unexpected EOF" },
                ));
            }
            Ok(m) => n += m,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The offset of the chunk in the file `name`, if this is the name of a chunk file.
fn parse_chunk_file_name(name: &str) -> Option<u64> {
    let is_valid = name.len() == 16 && name.bytes().all(|c| matches!(c, b'0'..=b'9' | b'A'..=b'F'));
    if is_valid { u64::from_str_radix(name, 16).ok() } else { None }
}

impl Queue {
    /// Opens the queue at `path`. If `max_pending_bytes` is greater than 0, then the oldest data is
    /// deleted when the size of the queue exceeds it.
    pub fn must_open(path: &Path, name: &str, max_pending_bytes: i64) -> Self {
        let max_pending_bytes = u64::try_from(max_pending_bytes).unwrap_or(0);
        Self::must_open_internal(path, name, DEFAULT_CHUNK_FILE_SIZE, MAX_BLOCK_SIZE, max_pending_bytes)
    }

    pub(super) fn must_open_internal(
        path: &Path,
        name: &str,
        chunk_file_size: u64,
        max_block_size: u64,
        max_pending_bytes: u64,
    ) -> Self {
        if chunk_file_size < HEADER_SIZE || chunk_file_size - HEADER_SIZE < max_block_size {
            panicf!(
                "BUG: too small chunkFileSize={} for maxBlockSize={}; chunkFileSize must fit at least one block",
                chunk_file_size,
                max_block_size
            );
        }
        if max_block_size == 0 {
            panicf!("BUG: maxBlockSize must be greater than 0; got {}", max_block_size);
        }
        let open = || {
            let mut q = Self::new(path, name, chunk_file_size, max_block_size, max_pending_bytes);
            q.try_open().map(|()| q)
        };
        open().unwrap_or_else(|e| {
            errorf!("cannot open persistent queue at {:?}: {:#}; cleaning it up and trying again", path, e);
            fs::must_remove_dir_contents(path);
            open().unwrap_or_else(|e| panicf!("FATAL: {:#}", e))
        })
    }

    fn new(path: &Path, name: &str, chunk_file_size: u64, max_block_size: u64, max_pending_bytes: u64) -> Self {
        let labels = format!("{{path={}, name={}}}", Quoted(&path.to_string_lossy()), Quoted(name));
        let counter = |metric: &str| get_or_create_counter(&format!("vm_persistentqueue_{metric}_total{labels}"));
        Self {
            chunk_file_size,
            max_block_size,
            max_pending_bytes,
            dir: path.to_owned(),
            name: name.to_owned(),
            flock: None,
            reader: End::closed(),
            writer: End::closed(),
            writer_flushed_offset: 0,
            last_metainfo_flush_time: 0,
            has_data_to_flush: false,
            blocks_dropped: counter("blocks_dropped"),
            bytes_dropped: counter("bytes_dropped"),
            blocks_written: counter("blocks_written"),
            bytes_written: counter("bytes_written"),
            blocks_read: counter("blocks_read"),
            bytes_read: counter("bytes_read"),
        }
    }

    fn try_open(&mut self) -> Result<()> {
        let path = self.dir.clone();
        fs::must_mkdir_if_not_exist(&path);
        self.flock = Some(fs::must_create_flock_file(&path));
        fs::must_sync_path_and_parent_dir(&path);

        let metainfo_path = self.metainfo_path();
        let mi = Metainfo::read_from_file(&metainfo_path).unwrap_or_else(|e| {
            errorf!(
                "cannot read metainfo for persistent queue from {:?}: {:#}; re-creating {:?}",
                metainfo_path,
                e,
                path
            );
            None
        });
        let mi = match mi {
            Some(mi) => mi,
            None => self.create_files(&metainfo_path)?,
        };

        for entry in fs::must_read_dir(&path) {
            let file_path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                errorf!("skipping unknown directory {:?}", file_path);
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == METAINFO_FILENAME || name == fs::FLOCK_FILENAME {
                continue;
            }
            match parse_chunk_file_name(&name) {
                Some(offset) => self.open_chunk(file_path, offset, &mi),
                None => errorf!("skipping unknown file {:?}", file_path),
            }
        }
        if self.reader.stream.is_none() {
            bail!("couldn't find chunk file for reading in {path:?}");
        }
        if self.writer.stream.is_none() {
            bail!("couldn't find chunk file for writing in {path:?}");
        }
        if self.reader.offset > self.writer.offset {
            bail!("readerOffset={} cannot exceed writerOffset={}", self.reader.offset, self.writer.offset);
        }
        Ok(())
    }

    /// Re-creates the missing or broken files from scratch.
    fn create_files(&mut self, metainfo_path: &Path) -> Result<Metainfo> {
        self.flock = None;
        fs::must_remove_dir_contents(&self.dir);
        self.flock = Some(fs::must_create_flock_file(&self.dir));
        let mi = Metainfo { name: self.name.clone(), ..Metainfo::default() };
        mi.write_to_file(metainfo_path).with_context(|| format!("cannot create {metainfo_path:?}"))?;
        fs::must_write_atomic(self.chunk_file_path(0), &[], false);
        Ok(mi)
    }

    /// Opens the chunk file at `path` for reading and writing, if `mi` points to it.
    /// Unexpected files are removed.
    fn open_chunk(&mut self, path: PathBuf, offset: u64, mi: &Metainfo) {
        if !offset.is_multiple_of(self.chunk_file_size) {
            errorf!(
                "unexpected offset for chunk file {:?}: {}; it must be multiple of {}; removing the file",
                path,
                offset,
                self.chunk_file_size
            );
            return fs::must_remove_path(&path);
        }
        let end = offset.saturating_add(self.chunk_file_size);
        if mi.reader_offset >= end {
            errorf!("unexpected chunk file found from the past: {:?}; removing it", path);
            return fs::must_remove_path(&path);
        }
        if mi.writer_offset < offset {
            errorf!("unexpected chunk file found from the future: {:?}; removing it", path);
            return fs::must_remove_path(&path);
        }
        if mi.reader_offset >= offset && !self.open_reader(&path, mi.reader_offset) {
            return;
        }
        if mi.writer_offset < end {
            self.open_writer(&path, mi.writer_offset);
        }
    }

    /// Returns false if the file is broken; it is removed then.
    fn open_reader(&mut self, path: &Path, offset: u64) -> bool {
        let local_offset = offset % self.chunk_file_size;
        self.reader = End { stream: None, path: path.to_owned(), offset, local_offset };
        let file_size = fs::must_file_size(path);
        if file_size < local_offset {
            errorf!(
                "chunk file {:?} size is too small for the given reader offset; file size {} bytes; reader offset: {} bytes; removing the file",
                path,
                file_size,
                local_offset
            );
            fs::must_remove_path(path);
            return false;
        }
        match Reader::open_at(path, local_offset, true) {
            Ok(r) => {
                self.reader.stream = Some(r);
                true
            }
            Err(e) => {
                errorf!("cannot open {:?} for reading at offset {}: {:#}; removing this file", path, local_offset, e);
                fs::must_remove_path(path);
                false
            }
        }
    }

    fn open_writer(&mut self, path: &Path, offset: u64) {
        let local_offset = offset % self.chunk_file_size;
        self.writer = End { stream: None, path: path.to_owned(), offset, local_offset };
        self.writer_flushed_offset = offset;
        let file_size = fs::must_file_size(path);
        if file_size < local_offset {
            errorf!(
                "{:?} size ({} bytes) is smaller than the writer offset ({} bytes); removing the file",
                path,
                file_size,
                local_offset
            );
            return fs::must_remove_path(path);
        }
        if file_size > local_offset {
            warnf!(
                "{:?} size ({} bytes) is bigger than writer offset ({} bytes); this may be the case on unclean shutdown (OOM, `kill -9`, hardware reset); trying to fix it by adjusting fileSize to {}",
                path,
                file_size,
                local_offset,
                local_offset
            );
        }
        match Writer::open_at(path, local_offset, false) {
            Ok(w) => self.writer.stream = Some(w),
            Err(e) => {
                errorf!("cannot open {:?} for writing at offset {}: {:#}; removing this file", path, local_offset, e);
                fs::must_remove_path(path);
            }
        }
    }

    /// Closes the queue, which mustn't be used afterwards.
    pub fn must_close(&mut self) {
        self.writer.stream = None;
        self.has_data_to_flush = false;
        self.reader.stream = None;
        if let Err(e) = self.flush_metainfo() {
            panicf!("FATAL: cannot flush chunked queue metainfo: {:#}", e);
        }
        self.flock = None;
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    fn chunk_file_path(&self, offset: u64) -> PathBuf {
        self.dir.join(format!("{offset:016X}"))
    }

    pub fn metainfo_path(&self) -> PathBuf {
        self.dir.join(METAINFO_FILENAME)
    }

    pub fn writer_path(&self) -> &Path {
        &self.writer.path
    }

    pub fn reader_offset(&self) -> u64 {
        self.reader.offset
    }

    pub fn writer_offset(&self) -> u64 {
        self.writer.offset
    }

    /// Removes the chunk file of the queue if the queue is empty.
    pub fn reset_if_empty(&mut self) {
        if self.reader.offset == self.writer.offset && self.reader.offset >= MIN_RESET_SIZE {
            self.must_reset_files();
        }
    }

    fn must_reset_files(&mut self) {
        if self.reader.path != self.writer.path {
            panicf!("BUG: readerPath={:?} doesn't match writerPath={:?}", self.reader.path, self.writer.path);
        }
        self.reader.stream = None;
        self.writer.stream = None;
        self.has_data_to_flush = false;
        fs::must_remove_path(&self.reader.path);

        let path = self.chunk_file_path(0);
        let writer = Writer::must_create(&path, false);
        let reader = Reader::must_open(&path, true);
        self.writer = End { stream: Some(writer), path: path.clone(), offset: 0, local_offset: 0 };
        self.reader = End { stream: Some(reader), path, offset: 0, local_offset: 0 };
        self.writer_flushed_offset = 0;
        if let Err(e) = self.flush_metainfo() {
            panicf!("FATAL: cannot flush metainfo: {:#}", e);
        }
    }

    /// Returns the number of bytes in the queue.
    pub fn get_pending_bytes(&self) -> u64 {
        let (r, w) = (self.reader.offset, self.writer.offset);
        w.checked_sub(r).unwrap_or_else(|| panicf!("BUG: readerOffset={} cannot exceed writerOffset={}", r, w))
    }

    /// Writes `block`, whose size cannot exceed [`MAX_BLOCK_SIZE`].
    pub fn must_write_block(&mut self, block: &[u8]) {
        if block.len() as u64 > self.max_block_size {
            panicf!(
                "BUG: too big block to send: {} bytes; it mustn't exceed {} bytes",
                block.len(),
                self.max_block_size
            );
        }
        if self.max_pending_bytes > 0 {
            let block_size = block.len() as u64 + HEADER_SIZE;
            self.drop_oldest_blocks(self.max_pending_bytes.saturating_sub(block_size));
            if block_size > self.max_pending_bytes {
                // The block is too big for the queue. Drop it.
                return;
            }
        }
        if let Err(e) = self.write_block(block) {
            panicf!("FATAL: {:#}", e);
        }
    }

    fn drop_oldest_blocks(&mut self, max_pending_bytes: u64) {
        let mut buf = Vec::new();
        while self.get_pending_bytes() > max_pending_bytes {
            buf.clear();
            match self.read_block_internal(&mut buf) {
                Ok(()) => {
                    self.blocks_dropped.inc();
                    self.bytes_dropped.add(buf.len() as u64);
                }
                Err(ReadError::EmptyQueue) => break,
                Err(ReadError::Other(e)) => panicf!("FATAL: cannot read the oldest block {:#}", e),
            }
        }
    }

    pub fn write_block(&mut self, block: &[u8]) -> Result<()> {
        let _timer = Timer::start(&WRITE_DURATION);
        if self.writer.local_offset + self.max_block_size + HEADER_SIZE > self.chunk_file_size {
            self.next_chunk_file_for_write().context("cannot create next chunk file")?;
        }
        self.write(&(block.len() as u64).to_be_bytes())
            .with_context(|| format!("cannot write header with size 8 bytes to {:?}", self.writer.path))?;
        self.write(block).with_context(|| {
            format!("cannot write block contents with size {} bytes to {:?}", block.len(), self.writer.path)
        })?;
        self.blocks_written.inc();
        self.bytes_written.add(block.len() as u64);
        self.flush_buf_and_metainfo_if_needed()
    }

    fn next_chunk_file_for_write(&mut self) -> Result<()> {
        // Closing the current chunk syncs it.
        self.writer.stream = None;
        self.has_data_to_flush = false;
        self.writer.skip_to_chunk(self.chunk_file_size);
        self.writer_flushed_offset = self.writer.offset;
        self.writer.path = self.chunk_file_path(self.writer.offset);
        self.writer.stream = Some(Writer::must_create(&self.writer.path, false));
        self.flush_metainfo().context("cannot flush metainfo")?;
        fs::must_sync_path(&self.dir);
        Ok(())
    }

    /// Appends the next block to `dst`. Returns false if the queue is empty.
    pub fn must_read_block_nonblocking(&mut self, dst: &mut Vec<u8>) -> bool {
        if self.get_pending_bytes() == 0 {
            return false;
        }
        match self.read_block_internal(dst) {
            Ok(()) => true,
            Err(ReadError::EmptyQueue) => false,
            Err(ReadError::Other(e)) => panicf!("FATAL: {:#}", e),
        }
    }

    /// Appends the next block to `dst`.
    pub fn read_block(&mut self, dst: &mut Vec<u8>) -> Result<()> {
        self.read_block_internal(dst).map_err(|e| match e {
            ReadError::EmptyQueue => anyhow!("the queue is empty"),
            ReadError::Other(e) => e,
        })
    }

    fn read_block_internal(&mut self, dst: &mut Vec<u8>) -> Result<(), ReadError> {
        let _timer = Timer::start(&READ_DURATION);
        if self.reader.local_offset + self.max_block_size + HEADER_SIZE > self.chunk_file_size {
            self.next_chunk_file_for_read().context("cannot open next chunk file")?;
        }
        let dst_len = dst.len();
        loop {
            let mut header = [0; HEADER_SIZE as usize];
            let block_len = match self.read_full(&mut header) {
                Ok(()) => u64::from_be_bytes(header),
                Err(e) => {
                    errorf!(
                        "skipping corrupted {:?}, since header with size 8 bytes cannot be read from it: {:#}",
                        self.reader.path,
                        e
                    );
                    self.skip_broken_chunk_file()?;
                    continue;
                }
            };
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/6241
            if block_len == 0 {
                errorf!("skipping corrupted {:?}, since zero block size is read from it", self.reader.path);
                self.skip_broken_chunk_file()?;
                continue;
            }
            if block_len > self.max_block_size {
                errorf!(
                    "skipping corrupted {:?}, since too big block size is read from it: {} bytes; cannot exceed {} bytes",
                    self.reader.path,
                    block_len,
                    self.max_block_size
                );
                self.skip_broken_chunk_file()?;
                continue;
            }

            dst.resize(dst_len + block_len as usize, 0);
            if let Err(e) = self.read_full(&mut dst[dst_len..]) {
                dst.truncate(dst_len);
                errorf!(
                    "skipping corrupted {:?}, since contents with size {} bytes cannot be read from it: {:#}",
                    self.reader.path,
                    block_len,
                    e
                );
                self.skip_broken_chunk_file()?;
                continue;
            }
            self.blocks_read.inc();
            self.bytes_read.add(block_len);
            return Ok(self.flush_buf_and_metainfo_if_needed()?);
        }
    }

    /// Recovers from a broken chunk file by skipping it.
    ///
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1030>
    fn skip_broken_chunk_file(&mut self) -> Result<(), ReadError> {
        self.reader.offset += self.chunk_file_size - self.reader.offset % self.chunk_file_size;
        if self.reader.offset >= self.writer.offset {
            self.must_reset_files();
            return Err(ReadError::EmptyQueue);
        }
        Ok(self.next_chunk_file_for_read()?)
    }

    /// Removes the current chunk and goes to the next one.
    fn next_chunk_file_for_read(&mut self) -> Result<()> {
        self.reader.stream = None;
        fs::must_remove_path(&self.reader.path);
        self.reader.skip_to_chunk(self.chunk_file_size);
        self.check_reader_writer_offsets()?;
        self.reader.path = self.chunk_file_path(self.reader.offset);
        self.reader.stream = Some(Reader::must_open(&self.reader.path, true));
        self.flush_metainfo().context("cannot flush metainfo")?;
        fs::must_sync_path(&self.dir);
        Ok(())
    }

    fn write(&mut self, buf: &[u8]) -> Result<()> {
        self.writer.stream().write_all(buf)?;
        self.writer.advance(buf.len());
        self.has_data_to_flush = true;
        Ok(())
    }

    fn read_full(&mut self, buf: &mut [u8]) -> Result<()> {
        if self.reader.offset + buf.len() as u64 > self.writer_flushed_offset {
            self.writer.stream().must_flush(false);
            self.writer_flushed_offset = self.writer.offset;
        }
        read_full(self.reader.stream(), buf)?;
        self.reader.advance(buf.len());
        self.check_reader_writer_offsets()
    }

    fn check_reader_writer_offsets(&self) -> Result<()> {
        let (r, w) = (self.reader.offset, self.writer.offset);
        if r > w {
            bail!(
                "readerOffset={r} cannot exceed writerOffset={w}; it is likely persistent queue files were corrupted on unclean shutdown"
            );
        }
        Ok(())
    }

    /// Syncs the files at most once per second.
    fn flush_buf_and_metainfo_if_needed(&mut self) -> Result<()> {
        let t = fasttime::unix_timestamp();
        if t == self.last_metainfo_flush_time {
            return Ok(());
        }
        if self.has_data_to_flush {
            self.writer.stream().must_flush(true);
            self.writer_flushed_offset = self.writer.offset;
            self.has_data_to_flush = false;
        }
        self.flush_metainfo().context("cannot flush metainfo")?;
        self.last_metainfo_flush_time = t;
        Ok(())
    }

    fn flush_metainfo(&self) -> Result<()> {
        let mi =
            Metainfo { name: self.name.clone(), reader_offset: self.reader.offset, writer_offset: self.writer.offset };
        let path = self.metainfo_path();
        mi.write_to_file(&path).with_context(|| format!("cannot write metainfo to {path:?}"))
    }
}
