//! Blocks of the TSDB on the disk.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use super::chunkenc::ChunkIter;
use super::chunks::{ChunkDecoder, ChunkReader};
use super::index::IndexReader;
use super::tombstones::{self, Tombstones};
use super::ulid::Ulid;

const META_VERSION_1: i64 = 1;

/// The contents of `meta.json`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BlockMeta {
    pub ulid: Ulid,
    /// The samples are in the range from `min_time` to `max_time`, without the latter.
    pub min_time: i64,
    pub max_time: i64,
    pub stats: BlockStats,
    compaction: Compaction,
    version: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BlockStats {
    pub num_samples: u64,
    pub num_series: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Compaction {
    /// The blocks which were merged into this one.
    parents: Option<Vec<Parent>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Parent {
    ulid: Ulid,
}

fn read_meta(dir: &Path) -> Result<BlockMeta> {
    let path = dir.join("meta.json");
    let data = std::fs::read(&path).with_context(|| format!("open {}", path.display()))?;
    let meta: BlockMeta = serde_json::from_slice(&data)?;
    if meta.version != META_VERSION_1 {
        bail!("unexpected meta file version {}", meta.version);
    }
    Ok(meta)
}

/// An open block.
pub struct Block {
    meta: BlockMeta,
    pub(super) index: IndexReader,
    pub(super) chunks: ChunkReader,
    pub(super) tombstones: Tombstones,
}

impl Block {
    /// Opens the block in `dir`. Its chunks have the usual encodings unless there is a `decoder`.
    pub fn open(dir: &Path, decoder: Option<ChunkDecoder>) -> Result<Block> {
        let decoder = decoder.unwrap_or_else(|| Arc::new(|encoding, data| ChunkIter::new(encoding, data)));
        Ok(Block {
            meta: read_meta(dir)?,
            chunks: ChunkReader::open(&dir.join("chunks"), decoder)?,
            index: IndexReader::open(&dir.join("index"))?,
            tombstones: tombstones::read(dir)?,
        })
    }

    pub fn meta(&self) -> &BlockMeta {
        &self.meta
    }
}

/// The sorted directories in `dir`.
pub fn sub_dirs(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort_unstable();
    Ok(dirs)
}

/// `DBReadOnly.Blocks`: opens all the blocks in `dir`, sorted by time. Other directories are ignored, and so are the
/// ones without a valid `meta.json`.
pub fn open_blocks(dir: &Path) -> Result<Vec<Block>> {
    let dirs = sub_dirs(dir).with_context(|| format!("find blocks: open {}", dir.display()))?;
    let is_block = |d: &&PathBuf| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| Ulid::parse(n).is_ok());
    let (mut blocks, mut corrupted) = (Vec::new(), Vec::new());
    for block_dir in dirs.iter().filter(is_block) {
        let Ok(meta) = read_meta(block_dir) else { continue };
        match Block::open(block_dir, None) {
            Ok(block) => blocks.push(block),
            Err(e) => corrupted.push((meta.ulid, e)),
        }
    }
    // Corrupted blocks which were merged into a valid one can be ignored.
    let parents = blocks.iter().flat_map(|b| b.meta.compaction.parents.iter().flatten());
    let parents: Vec<Ulid> = parents.map(|p| p.ulid).collect();
    corrupted.retain(|(ulid, _)| !parents.contains(ulid));
    if !corrupted.is_empty() {
        let errors: Vec<String> = corrupted.iter().map(|(id, e)| format!("corrupted block {id}: {e:#}")).collect();
        return Err(anyhow!(errors.join("\n")));
    }
    blocks.sort_by_key(|b| b.meta.min_time);
    Ok(blocks)
}
