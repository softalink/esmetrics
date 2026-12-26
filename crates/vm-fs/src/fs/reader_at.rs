//! Random access reads via mmap, with a `pread` fallback.
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, OnceLock};

use memmap2::{Advice, Mmap, MmapOptions};
use vm_runtime::{clock, counter, flag, panicf};

flag!(
    DISABLE_MMAP: bool,
    "fs.disableMmap",
    cfg!(target_pointer_width = "32"),
    "Whether to use pread() instead of mmap() for reading data files. By default, mmap() is used for 64-bit arches and pread() is used for 32-bit arches, since they cannot read data files bigger than 2^32 bytes in memory. mmap() is usually faster for reading small data chunks than pread()"
);
flag!(
    DISABLE_ADVISE_RANDOM_READ: bool,
    "fs.disableAdviseRandomRead",
    true,
    "Whether to disable FADV_RANDOM and MADV_RANDOM hints for data part files. Typical queries with selectors access data part files at random offsets, so FADV_RANDOM is enforced to reduce excessive disk readahead.Use this flag if your query read pattern benefits from sequential read (e.g. query by metric name without selectors) to prefer FADV_NORMAL."
);
flag!(
    DISABLE_MINCORE: bool,
    "fs.disableMincore",
    false,
    "Whether to disable the mincore() syscall for checking mmap()ed files. By default, mincore() is used to detect whether mmap()ed file pages are resident in memory. Disabling mincore() may be needed on older ZFS filesystems (below 2.1.5), since it may trigger ZFS bug. See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10327 for details."
);

counter!(READ_CALLS, "vm_fs_read_calls_total");
counter!(READ_BYTES, "vm_fs_read_bytes_total");
counter!(READERS, "vm_fs_readers");
counter!(MMAPPED_FILES, "vm_mmapped_files");

static PAGE_SIZE: LazyLock<u64> = LazyLock::new(|| {
    // SAFETY: sysconf has no preconditions.
    u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096)
});

/// Random access reading. Dropping the reader closes it.
pub trait MustReadAtCloser: Send + Sync {
    /// The file path, url or in-memory reference of the data.
    fn path(&self) -> &Path;

    /// Reads exactly `p.len()` bytes at offset `off`.
    fn must_read_at(&self, p: &mut [u8], off: u64);

    /// Closes the reader.
    fn must_close(self: Box<Self>) {}
}

/// Reads a file at random offsets.
pub struct ReaderAt {
    path: PathBuf,
    /// The file is opened on the first access.
    mmap: OnceLock<MmapReader>,
    advise_random_read: bool,
    use_local_stats: bool,
    read_calls: AtomicU64,
    read_bytes: AtomicU64,
    /// When the local stats must be pushed to the global ones.
    next_stats_flush: AtomicU64,
}

impl ReaderAt {
    /// `MustOpenReaderAt`. The file is opened lazily, which saves startup time and descriptors.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            mmap: OnceLock::new(),
            advise_random_read: false,
            use_local_stats: false,
            read_calls: AtomicU64::new(0),
            read_bytes: AtomicU64::new(0),
            next_stats_flush: AtomicU64::new(0),
        }
    }

    /// `NewReaderAt`: reads from the already opened `file`.
    pub fn from_file(path: impl Into<PathBuf>, file: File) -> Self {
        let r = Self::open(path);
        let mmap = MmapReader::new(&r.path, file, !*DISABLE_MMAP.get());
        // The cell is empty, since `r` was just created.
        let _ = r.mmap.set(mmap);
        r
    }

    /// Hints the OS about random access, unless `-fs.disableAdviseRandomRead` is set.
    #[must_use]
    pub fn with_advise_random_read(mut self, advise: bool) -> Self {
        self.advise_random_read = advise;
        self
    }

    /// Collects the read stats locally and pushes them to the global metrics about once a second,
    /// which helps on machines with many CPU cores.
    pub fn set_use_local_stats(&mut self) {
        self.use_local_stats = true;
    }

    fn reader(&self) -> &MmapReader {
        self.mmap.get_or_init(|| {
            let file = File::open(&self.path).unwrap_or_else(|e| {
                panicf!(
                    "FATAL: cannot open file for reading: {:?}: {e}; try increasing the limit on the number of open files via 'ulimit -n'",
                    self.path
                )
            });
            let mmap = MmapReader::new(&self.path, file, !*DISABLE_MMAP.get());
            if self.advise_random_read && !*DISABLE_ADVISE_RANDOM_READ.get() {
                mmap.must_advise(&self.path, libc::POSIX_FADV_RANDOM, Advice::Random);
            }
            mmap
        })
    }

    /// Hints that the file is read mostly sequentially, and optionally prefetches it.
    pub fn must_fadvise_sequential_read(&self, prefetch: bool) {
        let r = self.reader();
        r.must_advise(&self.path, libc::POSIX_FADV_SEQUENTIAL, Advice::Sequential);
        if prefetch {
            r.must_advise(&self.path, libc::POSIX_FADV_WILLNEED, Advice::WillNeed);
        }
    }

    fn flush_local_stats(&self) {
        READ_CALLS.add(self.read_calls.swap(0, Ordering::Relaxed));
        READ_BYTES.add(self.read_bytes.swap(0, Ordering::Relaxed));
    }
}

impl MustReadAtCloser for ReaderAt {
    fn path(&self) -> &Path {
        &self.path
    }

    fn must_read_at(&self, p: &mut [u8], off: u64) {
        if p.is_empty() {
            return;
        }
        self.reader().must_read_at(&self.path, p, off);
        if !self.use_local_stats {
            READ_CALLS.inc();
            READ_BYTES.add(p.len() as u64);
            return;
        }
        self.read_calls.fetch_add(1, Ordering::Relaxed);
        self.read_bytes.fetch_add(p.len() as u64, Ordering::Relaxed);
        let now = clock::now_secs();
        let next = self.next_stats_flush.load(Ordering::Relaxed);
        if now > next
            && self.next_stats_flush.compare_exchange(next, now + 1, Ordering::Relaxed, Ordering::Relaxed).is_ok()
        {
            self.flush_local_stats();
        }
    }
}

impl Drop for ReaderAt {
    fn drop(&mut self) {
        if self.use_local_stats {
            self.flush_local_stats();
        }
    }
}

struct MmapReader {
    file: File,
    /// `None` for empty files and if mmap is disabled.
    data: Option<Mmap>,
    len: usize,
    /// A bit per page known to be resident; empty if mincore isn't used.
    resident: Vec<AtomicU64>,
    next_cleanup: AtomicU64,
}

impl MmapReader {
    fn new(path: &Path, file: File, use_mmap: bool) -> Self {
        let (mut data, mut len, mut resident) = (None, 0, Vec::new());
        if use_mmap {
            let size = file.metadata().unwrap_or_else(|e| panicf!("FATAL: error in fstat({path:?}): {e}")).len();
            len = usize::try_from(size)
                .unwrap_or_else(|_| panicf!("FATAL: file is too big to be memory mapped: {path:?}"));
            if len > 0 {
                data = Some(mmap_file(path, &file, len));
                if !*DISABLE_MINCORE.get() {
                    let words = size.div_ceil(*PAGE_SIZE).div_ceil(64);
                    resident = (0..words).map(|_| AtomicU64::new(0)).collect();
                }
            }
        }
        READERS.inc();
        Self { file, data, len, resident, next_cleanup: AtomicU64::new(clock::now_secs() + 60) }
    }

    fn must_read_at(&self, path: &Path, p: &mut [u8], off: u64) {
        let Some(map) = &self.data else {
            return self.must_pread(path, p, off);
        };
        let range = usize::try_from(off).ok().and_then(|off| Some(off..off.checked_add(p.len())?));
        let Some(range) = range.filter(|r| r.end <= self.len) else {
            panicf!(
                "BUG: off={off} is out of allowed range [0...{}] for len(p)={} in file {path:?}",
                self.len as i64 - p.len() as i64,
                p.len()
            );
        };
        if self.is_resident(map, off, p.len()) {
            p.copy_from_slice(&map[range]);
        } else {
            // Reading via a syscall avoids page faults on the calling thread, see
            // https://valyala.medium.com/mmap-in-go-considered-harmful-d92a25cb161d
            self.must_pread(path, p, off);
        }
    }

    /// The pages covering `len` bytes at `off`.
    fn pages(off: u64, len: usize) -> std::ops::RangeInclusive<u64> {
        off / *PAGE_SIZE..=(off + len as u64 - 1) / *PAGE_SIZE
    }

    fn must_pread(&self, path: &Path, p: &mut [u8], off: u64) {
        if let Err(e) = self.file.read_exact_at(p, off) {
            panicf!("FATAL: cannot read {} bytes at offset {off} of file {path:?}: {e}", p.len());
        }
        if self.resident.is_empty() {
            return;
        }
        // The pages just read may be read via mmap from now on.
        for page in Self::pages(off, p.len()) {
            if let Some(word) = self.resident.get((page / 64) as usize) {
                word.fetch_or(1 << (page % 64), Ordering::Relaxed);
            }
        }
    }

    fn is_resident(&self, map: &Mmap, off: u64, len: usize) -> bool {
        if self.resident.is_empty() {
            return true;
        }
        let now = clock::now_secs();
        let next = self.next_cleanup.load(Ordering::Relaxed);
        if now > next
            && self.next_cleanup.compare_exchange(next, now + 60, Ordering::Relaxed, Ordering::Relaxed).is_ok()
        {
            self.resident.iter().for_each(|w| w.store(0, Ordering::Relaxed));
        }
        Self::pages(off, len).all(|page| {
            let word = &self.resident[(page / 64) as usize];
            let mask = 1 << (page % 64);
            if word.load(Ordering::Relaxed) & mask != 0 {
                return true;
            }
            let ok = mincore(map, (page * *PAGE_SIZE) as usize);
            if ok {
                word.fetch_or(mask, Ordering::Relaxed);
            }
            ok
        })
    }

    fn must_advise(&self, path: &Path, fadvice: libc::c_int, madvice: Advice) {
        // SAFETY: the descriptor is owned by `self.file`.
        let code = unsafe { libc::posix_fadvise(self.file.as_raw_fd(), 0, 0, fadvice) };
        if code != 0 {
            let err = std::io::Error::from_raw_os_error(code);
            panicf!("FATAL: cannot apply fadvise({fadvice}) hint to {path:?}: {err}");
        }
        if let Some(map) = &self.data
            && let Err(e) = map.advise(madvice)
        {
            panicf!("FATAL: cannot apply madvise({madvice:?}) hint to {path:?}: {e}");
        }
    }
}

impl Drop for MmapReader {
    fn drop(&mut self) {
        if self.data.take().is_some() {
            MMAPPED_FILES.dec();
        }
        READERS.dec();
    }
}

fn mmap_file(path: &Path, file: &File, len: usize) -> Mmap {
    // Round up to 4KB as `man 2 mmap` recommends; it helps against SIGBUS in over-reading copies.
    let rounded = len.next_multiple_of(4096);
    // SAFETY: the data files read this way are immutable, so the mapping doesn't change under us.
    let map = unsafe { MmapOptions::new().len(rounded).map(file) };
    let map = map.unwrap_or_else(|e| {
        panicf!(
            "FATAL: cannot mmap {path:?}: cannot mmap file with size {rounded} bytes; already memory mapped files: {}: {e}; try increasing /proc/sys/vm/max_map_count or passing -fs.disableMmap command-line flag to the application",
            MMAPPED_FILES.get()
        )
    });
    MMAPPED_FILES.inc();
    map
}

/// Whether the page of `map` at the page-aligned offset `off` is in memory.
fn mincore(map: &Mmap, off: usize) -> bool {
    let mut result = 0u8;
    let page = map[off..].as_ptr().cast_mut();
    // SAFETY: `page` is a page-aligned address inside the mapping, and one byte of `result` covers one page.
    if unsafe { libc::mincore(page.cast(), 1, &raw mut result) } != 0 {
        panicf!("FATAL: cannot call mincore(ptr={page:p}, 1): {}", std::io::Error::last_os_error());
    }
    result & 1 == 1
}

#[cfg(test)]
mod tests;
