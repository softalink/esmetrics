//! A part, which is stored in memory until it is merged or flushed to disk.
use std::path::Path;

use esm_fs::filestream::ParallelStreamWriter;
use esm_fs::fs;
use esm_util::chunkedbuffer::Buffer;
use esm_util::fasttime;

use super::filenames::{INDEX_FILENAME, METAINDEX_FILENAME, TIMESTAMPS_FILENAME, VALUES_FILENAME};
use super::part_header::PartHeader;
use super::raw_row::{RawRow, RawRows, RowsFilter, marshal_to_inmemory_part};

/// An in-memory part. It isn't modified after it has been built, so it is shared via `Arc`.
///
/// Dropping it returns the memory to the pool of chunks.
#[derive(Default)]
pub struct InmemoryPart {
    pub(super) ph: PartHeader,
    pub(super) timestamps_data: Buffer,
    pub(super) values_data: Buffer,
    pub(super) index_data: Buffer,
    pub(super) metaindex_data: Buffer,
    /// The unix timestamp in seconds of the moment when the part was created from raw rows.
    pub creation_time: u64,
}

impl InmemoryPart {
    /// Builds a part from `rows`, which cannot be empty.
    pub fn from_rows(rows: &[RawRow]) -> Self {
        let mut raw_rows = RawRows::default();
        raw_rows.extend(rows);
        Self::from_raw_rowss(&mut [raw_rows], None)
    }

    /// Builds a part from `rows`, which cannot be empty. The rows may be only recycled after that.
    pub fn from_raw_rows(rows: &mut RawRows) -> Self {
        Self::from_raw_rowss(std::slice::from_mut(rows), None)
    }

    /// Builds a part from all the rows in `rowss`, which cannot be empty. The rows may be only recycled after that.
    pub fn from_raw_rowss(rowss: &mut [RawRows], filter: Option<&mut RowsFilter<'_>>) -> Self {
        let mut mp = Self::default();
        mp.ph = marshal_to_inmemory_part(&mut mp, rowss, filter);
        mp.creation_time = fasttime::unix_timestamp();
        mp
    }

    pub fn header(&self) -> &PartHeader {
        &self.ph
    }

    /// Stores the part to the directory `path`, which mustn't exist.
    pub fn must_store_to_disk(&self, path: &Path) {
        fs::must_mkdir_fail_if_exist(path);

        let mut psw = ParallelStreamWriter::new();
        for (name, data) in [
            (TIMESTAMPS_FILENAME, &self.timestamps_data),
            (VALUES_FILENAME, &self.values_data),
            (INDEX_FILENAME, &self.index_data),
            (METAINDEX_FILENAME, &self.metaindex_data),
        ] {
            psw.add(path.join(name), move |w| data.write_to(w).1);
        }
        psw.run();

        self.ph.must_write_metadata(path);

        fs::must_sync_path_and_parent_dir(path);
    }

    /// Returns the approximate size of the memory occupied by the part.
    pub fn size(&self) -> u64 {
        [&self.timestamps_data, &self.values_data, &self.index_data, &self.metaindex_data]
            .iter()
            .map(|b| b.size_bytes() as u64)
            .sum()
    }

    /// Returns the contents of the metaindex.
    pub(super) fn read_metaindex(&self) -> Vec<u8> {
        let mut data = vec![0; self.metaindex_data.len()];
        self.metaindex_data.must_read_at(&mut data, 0);
        data
    }
}

impl Drop for InmemoryPart {
    fn drop(&mut self) {
        for b in [&mut self.timestamps_data, &mut self.values_data, &mut self.index_data, &mut self.metaindex_data] {
            b.reset();
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
