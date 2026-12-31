//! Opening the blocks of a snapshot.
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};

use super::aggr_chunk::{AggrType, CHUNK_ENC_AGGR, aggregate};
use super::block_meta::{ResolutionLevel, read_resolution};
use crate::tsdb::chunkenc::ChunkIter;
use crate::tsdb::{Block, ChunkDecoder, sub_dirs};

/// A block with its Thanos metadata.
pub struct BlockInfo {
    pub block: Block,
    pub resolution: ResolutionLevel,
}

/// Decodes the aggregated chunks as chunks of `aggr_type`.
fn aggr_decoder(aggr_type: Option<AggrType>) -> ChunkDecoder {
    Arc::new(move |encoding, data| match aggr_type {
        Some(t) if encoding == CHUNK_ENC_AGGR => aggregate(data, t),
        _ => ChunkIter::new(encoding, data),
    })
}

/// Opens the blocks in `dir`, sorted by name.
pub fn open_blocks(dir: &Path, aggr_type: Option<AggrType>) -> Result<Vec<BlockInfo>> {
    let context = || format!("failed to read snapshot directory: open {}", dir.display());
    let mut blocks = Vec::new();
    for block_dir in sub_dirs(dir).with_context(context)? {
        // Directories without a meta.json aren't blocks.
        let meta_path = block_dir.join("meta.json");
        if std::fs::metadata(&meta_path).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            continue;
        }
        let shown = block_dir.display();
        let resolution =
            read_resolution(&meta_path).with_context(|| format!("failed to read Thanos metadata for block {shown}"))?;
        let decoder = (resolution.0 > 0).then(|| aggr_decoder(aggr_type));
        let block = Block::open(&block_dir, decoder).with_context(|| format!("failed to open block {shown}"))?;
        blocks.push(BlockInfo { block, resolution });
    }
    Ok(blocks)
}
