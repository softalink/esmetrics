//! Immutable parts and the caches of their blocks.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use esm_cache::blockcache::{Block, Cache};
use esm_fs::fs::{MustReadAtCloser, ParallelReaderAtOpener, ReaderAt};
use esm_runtime::{memory, panicf};

use super::block_header::IndexBlock;
use super::encoding::InmemoryBlock;
use super::filenames::{INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME, METAINDEX_FILENAME};
use super::inmemory_part::InmemoryPart;
use super::metaindex_row::MetaindexRows;
use super::part_header::PartHeader;

/// A block cache shared by all the tables. It is created on the first access.
pub(super) struct PartCache<B: Block> {
    cache: OnceLock<Cache<B>>,
    /// The size set by the user; zero means `default_memory_share`.
    max_size: AtomicUsize,
    default_memory_share: f64,
}

pub(super) static INDEX_BLOCKS: PartCache<IndexBlock> = PartCache::new(0.10);
pub(super) static DATA_BLOCKS: PartCache<InmemoryBlock> = PartCache::new(0.25);
pub(super) static DATA_BLOCKS_SPARSE: PartCache<InmemoryBlock> = PartCache::new(0.05);

impl<B: Block> PartCache<B> {
    const fn new(default_memory_share: f64) -> Self {
        Self { cache: OnceLock::new(), max_size: AtomicUsize::new(0), default_memory_share }
    }

    pub(super) fn get(&'static self) -> &'static Cache<B> {
        self.cache.get_or_init(|| Cache::new(|| self.max_size_bytes()))
    }

    /// Returns the cache if it has already been used.
    pub(super) fn get_if_used(&self) -> Option<&Cache<B>> {
        self.cache.get()
    }

    pub(super) fn max_size_bytes(&self) -> usize {
        match self.max_size.load(Ordering::Relaxed) {
            0 => (self.default_memory_share * memory::allowed() as f64) as usize,
            n => n,
        }
    }

    fn remove_blocks_for_part(&self, part: u64) {
        if let Some(cache) = self.cache.get() {
            cache.remove_blocks_for_part(part);
        }
    }
}

/// Overrides the default size of the `indexdb/indexBlocks` cache. Zero means the default.
pub fn set_index_blocks_cache_size(size: usize) {
    INDEX_BLOCKS.max_size.store(size, Ordering::Relaxed);
}

/// Overrides the default size of the `indexdb/dataBlocks` cache. Zero means the default.
pub fn set_data_blocks_cache_size(size: usize) {
    DATA_BLOCKS.max_size.store(size, Ordering::Relaxed);
}

/// Overrides the default size of the `indexdb/dataBlocksSparse` cache. Zero means the default.
pub fn set_data_blocks_sparse_cache_size(size: usize) {
    DATA_BLOCKS_SPARSE.max_size.store(size, Ordering::Relaxed);
}

pub(super) enum PartData {
    Memory(InmemoryPart),
    File(Box<PartFiles>),
}

/// The files of a part, which are opened on the first access.
pub(super) struct PartFiles {
    index: ReaderAt,
    items: ReaderAt,
    lens: ReaderAt,
}

pub(super) struct Part {
    /// Identifies the part in the caches.
    pub(super) id: u64,
    pub(super) ph: PartHeader,
    /// Empty for in-memory parts.
    pub(super) path: PathBuf,
    pub(super) size: u64,
    pub(super) metaindex: MetaindexRows,
    pub(super) data: PartData,
}

impl Part {
    fn new(ph: PartHeader, path: &Path, size: u64, metaindex_data: &[u8], data: PartData) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let metaindex = MetaindexRows::unmarshal(metaindex_data)
            .unwrap_or_else(|e| panicf!("FATAL: cannot unmarshal metaindexRows from {path:?}: {e:#}"));
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Self { id, ph, path: path.to_owned(), size, metaindex, data }
    }

    pub(super) fn from_inmemory(mp: InmemoryPart) -> Self {
        let mut metaindex_data = vec![0; mp.metaindex_data.len()];
        mp.metaindex_data.must_read_at(&mut metaindex_data, 0);
        Self::new(mp.ph.clone(), Path::new(""), mp.size(), &metaindex_data, PartData::Memory(mp))
    }

    pub(super) fn must_open_file_part(path: &Path) -> Self {
        let ph = PartHeader::must_read_metadata(path);
        let metaindex_path = path.join(METAINDEX_FILENAME);
        let metaindex_data =
            std::fs::read(&metaindex_path).unwrap_or_else(|e| panicf!("FATAL: cannot read {metaindex_path:?}: {e}"));

        let mut readers = [const { None }; 3];
        let mut sizes = [0; 3];
        // Keep the OS readahead enabled, since most of the searches read neighboring blocks.
        let mut pro = ParallelReaderAtOpener::new();
        for ((reader, size), name) in
            readers.iter_mut().zip(&mut sizes).zip([INDEX_FILENAME, ITEMS_FILENAME, LENS_FILENAME])
        {
            pro.add(path.join(name), reader, size, false);
        }
        pro.run();
        let [Some(index), Some(items), Some(lens)] = readers else {
            panicf!("BUG: ParallelReaderAtOpener didn't open all the files at {path:?}");
        };
        let size = metaindex_data.len() as u64 + sizes.iter().sum::<u64>();
        Self::new(ph, path, size, &metaindex_data, PartData::File(Box::new(PartFiles { index, items, lens })))
    }

    /// Returns the in-memory data of the part, or `None` for file parts.
    pub(super) fn inmemory(&self) -> Option<&InmemoryPart> {
        match &self.data {
            PartData::Memory(mp) => Some(mp),
            PartData::File(_) => None,
        }
    }

    pub(super) fn read_index_at(&self, dst: &mut [u8], offset: u64) {
        match &self.data {
            PartData::Memory(mp) => mp.index_data.must_read_at(dst, offset),
            PartData::File(files) => files.index.must_read_at(dst, offset),
        }
    }

    pub(super) fn read_items_at(&self, dst: &mut [u8], offset: u64) {
        match &self.data {
            PartData::Memory(mp) => mp.items_data.must_read_at(dst, offset),
            PartData::File(files) => files.items.must_read_at(dst, offset),
        }
    }

    pub(super) fn read_lens_at(&self, dst: &mut [u8], offset: u64) {
        match &self.data {
            PartData::Memory(mp) => mp.lens_data.must_read_at(dst, offset),
            PartData::File(files) => files.lens.must_read_at(dst, offset),
        }
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        INDEX_BLOCKS.remove_blocks_for_part(self.id);
        DATA_BLOCKS.remove_blocks_for_part(self.id);
        DATA_BLOCKS_SPARSE.remove_blocks_for_part(self.id);
    }
}
