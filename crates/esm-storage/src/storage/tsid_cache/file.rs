//! Saving the cache to disk and loading it.
//!
//! The cache is stored in a directory with the same name as in Go, but in a file unknown to Go. Every implementation
//! drops the directory written by the other one, so stale contents are never used after switching between them.
//! It must be a directory, since Go crashes when trying to remove a regular file.
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use esm_encoding::encoding::{marshal_bytes, marshal_var_uint64, unmarshal_bytes, unmarshal_var_uint64};
use esm_encoding::zstd;
use esm_fs::fs;
use esm_runtime::{clock, errorf, infof, panicf};
use xxhash_rust::xxh64::xxh64;

use super::entry::Entry;
use super::{TsidCache, hash};
use crate::storage::tsid::Tsid;

const FILENAME: &str = "tsids.bin";
/// It must be changed together with the format.
const MAGIC: &[u8; 16] = b"esmetrics-tsids1";
const COMPRESS_LEVEL: i32 = 1;
/// Entries are compressed in blocks of approximately this size.
const BLOCK_SIZE: usize = 256 * 1024;
/// Entries with more series are split, so the size of a block is limited.
const MAX_SERIES_PER_PART: usize = 1024;
/// Protects from allocating too much memory when reading a corrupted file.
const MAX_BLOCK_SIZE: usize = 64 * 1024 * 1024;

/// Marshals the series at the given positions. Parts of an entry are joined when loading them.
fn marshal_entry(dst: &mut Vec<u8>, e: &Entry, positions: Range<usize>) {
    marshal_bytes(dst, e.labels());
    marshal_var_uint64(dst, positions.len() as u64);
    for (i, series) in e.series().enumerate().skip(positions.start).take(positions.len()) {
        marshal_bytes(dst, e.name(i));
        series.tsid.marshal(dst);
    }
}

/// Writes the length of compressed `block`, its checksum and the data.
fn write_block(w: &mut impl Write, block: &[u8], compressed: &mut Vec<u8>) -> std::io::Result<()> {
    compressed.clear();
    zstd::compress_level(compressed, block, COMPRESS_LEVEL);
    w.write_all(&(compressed.len() as u64).to_le_bytes())?;
    w.write_all(&xxh64(compressed, 0).to_le_bytes())?;
    w.write_all(compressed)
}

fn read_u64(r: &mut impl Read) -> Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b).context("cannot read the header of a block")?;
    Ok(u64::from_le_bytes(b))
}

/// Reads the next block to `dst`. Returns false at the end of the cache.
fn read_block(r: &mut impl Read, dst: &mut Vec<u8>, compressed: &mut Vec<u8>) -> Result<bool> {
    let len = read_u64(r)? as usize;
    if len == 0 {
        return Ok(false);
    }
    ensure!(len <= MAX_BLOCK_SIZE, "too big block: {len} bytes");
    let checksum = read_u64(r)?;
    compressed.clear();
    compressed.resize(len, 0);
    r.read_exact(compressed).context("cannot read a block")?;
    ensure!(xxh64(compressed, 0) == checksum, "unexpected checksum of a block");
    dst.clear();
    zstd::decompress(dst, compressed).context("cannot decompress a block")?;
    Ok(true)
}

fn unmarshal_entries(c: &TsidCache, mut src: &[u8]) -> Result<()> {
    while !src.is_empty() {
        let (labels, n) = unmarshal_bytes(src).context("cannot unmarshal labels")?;
        src = &src[n..];
        let (count, n) = unmarshal_var_uint64(src).context("cannot unmarshal the number of series")?;
        src = &src[n..];
        let h = hash(labels);
        for _ in 0..count {
            let (metric_group, n) = unmarshal_bytes(src).context("cannot unmarshal metric group")?;
            let (tsid, tail) = Tsid::unmarshal(&src[n..])?;
            src = tail;
            c.set(h, labels, metric_group, tsid);
        }
    }
    Ok(())
}

impl TsidCache {
    /// Loads the cache from the directory `path`.
    ///
    /// Returns an empty cache if there is no valid cache there, for example if it has been written by Go.
    pub(in crate::storage) fn load(path: &Path, max_bytes: usize) -> Self {
        let file = path.join(FILENAME);
        if fs::is_path_exist(&file) {
            let c = Self::new(max_bytes);
            match c.load_from_file(&file) {
                Ok(()) => {
                    infof!("loaded cache at {} with maxSize {} bytes", path.display(), max_bytes);
                    return c;
                }
                Err(e) => errorf!("invalid cache at {}: {:#}", path.display(), e),
            }
        } else if fs::is_path_exist(path) {
            infof!("ignoring the cache at {}, since it is written by another application", path.display());
        }
        infof!("creating new cache at {} with max size {} bytes", path.display(), max_bytes);
        Self::new(max_bytes)
    }

    fn load_from_file(&self, file: &Path) -> Result<()> {
        let mut r = BufReader::new(File::open(file).context("cannot open the file")?);
        let mut magic = [0; MAGIC.len()];
        r.read_exact(&mut magic).context("cannot read the file header")?;
        ensure!(magic == *MAGIC, "unsupported file format");
        let (mut block, mut compressed) = (Vec::new(), Vec::new());
        while read_block(&mut r, &mut block, &mut compressed)? {
            unmarshal_entries(self, &block)?;
        }
        Ok(())
    }

    /// Atomically saves the cache to the directory `path`.
    pub(in crate::storage) fn must_save(&self, path: &Path) {
        let start_time = clock::monotonic_nanos();
        infof!("saving cache to {}", path.display());
        if let Err(e) = self.save(path) {
            panicf!("FATAL: cannot save cache to {}: {e:#}", path.display());
        }
        let mut stats = Default::default();
        self.update_stats(&mut stats);
        infof!(
            "cache has been successfully saved to {} in {:.3} seconds; entriesCount: {}, sizeBytes: {}",
            path.display(),
            (clock::monotonic_nanos() - start_time) as f64 / 1e9,
            stats.entries_count,
            stats.bytes_size
        );
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut tmp_name = path.file_name().context("missing file name")?.to_owned();
        tmp_name.push(".tmp");
        let tmp_dir: PathBuf = path.with_file_name(tmp_name);
        remove_dir(&tmp_dir)?;
        std::fs::create_dir_all(&tmp_dir).with_context(|| format!("cannot create {tmp_dir:?}"))?;
        self.save_to_file(&tmp_dir.join(FILENAME))
            .with_context(|| format!("cannot write cache data to {tmp_dir:?}"))?;
        // Drop the old contents, since renaming onto a non-empty dir fails.
        remove_dir(path)?;
        std::fs::rename(&tmp_dir, path).with_context(|| format!("cannot rename {tmp_dir:?} to {path:?}"))
    }

    fn save_to_file(&self, file: &Path) -> Result<()> {
        let mut w = File::create(file)?;
        w.write_all(MAGIC)?;
        let (mut block, mut compressed) = (Vec::new(), Vec::new());
        for shard in &self.shards {
            let shard = shard.read();
            for e in shard.entries.values() {
                for start in (0..e.len()).step_by(MAX_SERIES_PER_PART) {
                    marshal_entry(&mut block, e, start..e.len().min(start + MAX_SERIES_PER_PART));
                    if block.len() >= BLOCK_SIZE {
                        write_block(&mut w, &block, &mut compressed)?;
                        block.clear();
                    }
                }
            }
        }
        if !block.is_empty() {
            write_block(&mut w, &block, &mut compressed)?;
        }
        // The end of the cache.
        w.write_all(&0_u64.to_le_bytes())?;
        Ok(())
    }
}

fn remove_dir(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("cannot remove old contents at {path:?}"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks bigger than [`MAX_BLOCK_SIZE`] cannot be loaded.
    #[test]
    fn big_entry_is_saved_in_multiple_blocks() {
        const GROUPS: u64 = 50_000;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metricName_tsid");
        let c = TsidCache::new(100 << 20);
        let group = |i: u64| format!("some_metric_name_total_{i}").into_bytes();
        for metric_id in 0..GROUPS {
            c.set(1, b"labels", &group(metric_id), Tsid { metric_id, ..Tsid::default() });
        }
        c.must_save(&path);

        let mut r = BufReader::new(File::open(path.join(FILENAME)).unwrap());
        r.read_exact(&mut [0; MAGIC.len()]).unwrap();
        let (mut block, mut compressed, mut blocks_count) = (Vec::new(), Vec::new(), 0);
        while read_block(&mut r, &mut block, &mut compressed).unwrap() {
            assert!(block.len() < 2 * BLOCK_SIZE, "{}", block.len());
            blocks_count += 1;
        }
        assert!(blocks_count > 1);

        let loaded = TsidCache::load(&path, 100 << 20);
        for i in 0..GROUPS {
            let metric_id = loaded.get(hash(b"labels"), b"labels", &group(i), |series| series.tsid.metric_id);
            assert_eq!(metric_id, Some(i));
        }
    }
}
