//! `tsdb/chunks`: the files with the chunks of a block.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_backup::crc32c;
use memmap2::Mmap;

use super::chunkenc::ChunkIter;
use super::decbuf::{Decbuf, MAX_UVARINT32_LEN, invalid_size};
use super::tombstones::Interval;

const MAGIC: u32 = 0x85BD_40DD;
const FORMAT_V1: u8 = 1;
const HEADER_LEN: usize = 8;

/// Creates the decoder of a chunk from its encoding and its data.
pub type ChunkDecoder = Arc<dyn for<'a> Fn(u8, &'a [u8]) -> Result<ChunkIter<'a>> + Send + Sync>;

/// A chunk in the index.
#[derive(Clone, Copy, Debug)]
pub struct ChunkMeta {
    /// The number of the segment in the upper 4 bytes and the offset in the lower ones.
    pub reference: u64,
    pub min_time: i64,
    pub max_time: i64,
}

impl ChunkMeta {
    pub fn range(&self) -> Interval {
        Interval { min: self.min_time, max: self.max_time }
    }
}

pub fn map_file(path: &Path) -> Result<Mmap> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    // SAFETY: the files of blocks aren't modified after they were written.
    unsafe { Mmap::map(&file) }.with_context(|| format!("mmap {}", path.display()))
}

pub struct ChunkReader {
    segments: Vec<Mmap>,
    decoder: ChunkDecoder,
}

/// The files with numeric names, sorted by name.
fn segment_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let context = || format!("open {}", dir.display());
    for entry in std::fs::read_dir(dir).with_context(context)? {
        let entry = entry.with_context(context)?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|n| n.bytes().all(|c| c.is_ascii_digit()) && n.parse::<u64>().is_ok()) {
            files.push(entry.path());
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn check_header(segment: &[u8], index: usize) -> Result<()> {
    if segment.len() < HEADER_LEN {
        return Err(invalid_size().context(format!("invalid segment header in segment {index}")));
    }
    let mut d = Decbuf(segment);
    let magic = d.be32()?;
    if magic != MAGIC {
        bail!("invalid magic number {magic:x}");
    }
    let version = d.byte()?;
    if version != FORMAT_V1 {
        bail!("invalid chunk format version {version}");
    }
    Ok(())
}

impl ChunkReader {
    pub fn open(dir: &Path, decoder: ChunkDecoder) -> Result<ChunkReader> {
        let segments = segment_files(dir)?.into_iter().map(|f| map_file(&f).context("mmap files"));
        let segments = segments.collect::<Result<Vec<Mmap>>>()?;
        for (i, segment) in segments.iter().enumerate() {
            check_header(segment, i)?;
        }
        Ok(ChunkReader { segments, decoder })
    }

    pub fn chunk(&self, meta: ChunkMeta) -> Result<ChunkIter<'_>> {
        let (index, start) = ((meta.reference >> 32) as usize, meta.reference as u32 as usize);
        let Some(segment) = self.segments.get(index) else { bail!("segment index {index} out of range") };
        let available = segment.len();
        let required = start + MAX_UVARINT32_LEN;
        let Some(head) = segment.get(start..required) else {
            bail!(
                "segment doesn't include enough bytes to read the chunk size data field - required:{required}, \
                 available:{available}"
            );
        };
        let mut head = Decbuf(head);
        let len = head.uvarint().map_err(|_| anyhow::anyhow!("reading chunk length failed with 0"))?;
        let start = required - head.0.len();
        // The length is at most 35 bits long. It doesn't include the encoding and the checksum.
        let end = start + 1 + len as usize;
        let Some((contents, sum)) = segment.get(start..end + 4).and_then(|c| c.split_last_chunk::<4>()) else {
            let required = end + 4;
            bail!(
                "segment doesn't include enough bytes to read the chunk - required:{required}, available:{available}"
            );
        };
        let (want, got) = (u32::from_be_bytes(*sum), crc32c(contents));
        if want != got {
            bail!("checksum mismatch expected:{want:x}, actual:{got:x}");
        }
        (self.decoder)(contents[0], &contents[1..])
    }
}
