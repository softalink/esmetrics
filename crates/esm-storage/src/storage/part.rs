//! A searchable part, which is stored either on disk or in memory.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use esm_cache::blockcache;
use esm_fs::fs::{self, MustReadAtCloser, ParallelReaderAtOpener, ReaderAt};
use esm_runtime::{memory, panicf};

use super::block_header::BlockHeader;
use super::block_stream_reader::must_read_metaindex_file;
use super::filenames::{INDEX_FILENAME, METAINDEX_FILENAME, TIMESTAMPS_FILENAME, VALUES_FILENAME};
use super::inmemory_part::InmemoryPart;
use super::metaindex_row::{MetaindexRow, unmarshal_metaindex_rows};
use super::part_header::PartHeader;

/// The cache for index blocks of all the parts.
pub(super) static IB_CACHE: LazyLock<blockcache::Cache<IndexBlock>> = LazyLock::new(|| {
    let max_size = (0.1 * memory::allowed() as f64) as usize;
    blockcache::Cache::new(move || max_size)
});

/// Unmarshaled index block.
pub(super) struct IndexBlock {
    pub(super) bhs: Vec<BlockHeader>,
}

impl blockcache::Block for IndexBlock {
    fn size_bytes(&self) -> usize {
        self.bhs.capacity() * size_of::<BlockHeader>()
    }
}

struct Files {
    timestamps: ReaderAt,
    values: ReaderAt,
    index: ReaderAt,
}

enum Source {
    Memory(Arc<InmemoryPart>),
    /// It is `None` only while the part is being dropped.
    Files(Option<Box<Files>>),
}

macro_rules! part_readers {
    ($($name:ident => $file:ident, $buffer:ident;)*) => { $(
        pub(super) fn $name(&self, dst: &mut [u8], offset: u64) {
            match &self.source {
                Source::Memory(mp) => mp.$buffer.must_read_at(dst, offset),
                Source::Files(Some(files)) => files.$file.must_read_at(dst, offset),
                Source::Files(None) => panicf!("BUG: reading from the closed part {self}"),
            }
        }
    )* };
}

/// A searchable part containing time series data.
///
/// Dropping the last reference closes the files and deletes them after a [`Self::set_must_drop`] call.
pub struct Part {
    /// The unique id for the cache of index blocks.
    pub(super) id: u64,
    pub(super) ph: PartHeader,
    /// Filesystem path to the part; empty for an in-memory part.
    path: PathBuf,
    /// Total size in bytes of part data.
    pub(super) size: u64,
    source: Source,
    pub(super) metaindex: Vec<MetaindexRow>,
    must_drop: AtomicBool,
}

impl Part {
    fn new(ph: PartHeader, path: PathBuf, size: u64, metaindex: Vec<MetaindexRow>, source: Source) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Self { id, ph, path, size, source, metaindex, must_drop: AtomicBool::new(false) }
    }

    /// Opens a file-based part at `path`.
    pub fn must_open(path: &Path) -> Self {
        let ph = PartHeader::must_read_metadata(path);
        let metaindex = must_read_metaindex_file(path);
        let metaindex_size = fs::must_file_size(path.join(METAINDEX_FILENAME));

        // Open part files in parallel in order to speed up this process
        // on high-latency storage systems such as NFS and Ceph.
        let (mut timestamps, mut values, mut index) = (None, None, None);
        let (mut timestamps_size, mut values_size, mut index_size) = (0, 0, 0);
        let mut pro = ParallelReaderAtOpener::new();
        pro.add(path.join(TIMESTAMPS_FILENAME), &mut timestamps, &mut timestamps_size, true);
        pro.add(path.join(VALUES_FILENAME), &mut values, &mut values_size, true);
        pro.add(path.join(INDEX_FILENAME), &mut index, &mut index_size, false);
        pro.run();
        let (Some(timestamps), Some(values), Some(index)) = (timestamps, values, index) else {
            panicf!("BUG: missing files for the part {path:?}");
        };

        let size = timestamps_size + values_size + index_size + metaindex_size;
        let source = Source::Files(Some(Box::new(Files { timestamps, values, index })));
        Self::new(ph, path.to_owned(), size, metaindex, source)
    }

    /// Returns a searchable part for `mp`.
    pub fn from_inmemory_part(mp: Arc<InmemoryPart>) -> Self {
        let metaindex = unmarshal_metaindex_rows(&mp.read_metaindex())
            .unwrap_or_else(|e| panicf!("BUG: cannot unmarshal metaindex data from inmemoryPart: {e:#}"));
        Self::new(mp.ph.clone(), PathBuf::new(), mp.size(), metaindex, Source::Memory(mp))
    }

    part_readers! {
        read_timestamps_at => timestamps, timestamps_data;
        read_values_at => values, values_data;
        read_index_at => index, index_data;
    }

    /// Returns the path to the part, which is empty for an in-memory part.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn header(&self) -> &PartHeader {
        &self.ph
    }

    pub(super) fn inmemory_part(&self) -> Option<&Arc<InmemoryPart>> {
        match &self.source {
            Source::Memory(mp) => Some(mp),
            Source::Files(_) => None,
        }
    }

    pub(super) fn is_inmemory(&self) -> bool {
        self.inmemory_part().is_some()
    }

    /// Schedules deletion of the part files as soon as nobody uses the part.
    ///
    /// It must be called only after the part was removed from the list of active parts.
    pub(super) fn set_must_drop(&self) {
        self.must_drop.store(true, Ordering::Release);
    }

    pub(super) fn metaindex_size_bytes(&self) -> u64 {
        (self.metaindex.capacity() * size_of::<MetaindexRow>()) as u64
    }

    /// Returns a part, which has only the size.
    #[cfg(test)]
    pub(super) fn with_size(size: u64) -> Self {
        Self::new(PartHeader::default(), PathBuf::new(), size, Vec::new(), Source::Memory(Arc::default()))
    }
}

impl std::fmt::Display for Part {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_inmemory() { self.ph.fmt(f) } else { self.path.display().fmt(f) }
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if let Source::Files(files) = &mut self.source
            && let Some(files) = files.take()
        {
            // Close files in parallel in order to speed up this process on storage systems with high latency
            // such as NFS or Ceph.
            let Files { timestamps, values, index } = *files;
            fs::must_close_parallel([timestamps, values, index]);
            if self.must_drop.load(Ordering::Acquire) {
                fs::must_remove_dir(&self.path);
            }
        }
        IB_CACHE.remove_blocks_for_part(self.id);
    }
}
