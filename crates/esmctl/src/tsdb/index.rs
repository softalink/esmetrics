//! `tsdb/index`: the index file of a block.

// Copyright The Prometheus Authors
// Licensed under the Apache License, Version 2.0, see LICENSE.
// Translated from Go to Rust and modified.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use memmap2::Mmap;
use parking_lot::Mutex;

use super::chunks::{ChunkMeta, map_file};
use super::decbuf::{Decbuf, invalid_size};
use super::matcher::RegexpMatcher;

const MAGIC: u32 = 0xBAAA_D700;
const HEADER_LEN: usize = 5;
/// Six offsets and a checksum.
const TOC_LEN: usize = 6 * 8 + 4;
const FORMAT_V1: u8 = 1;
const FORMAT_V3: u8 = 3;
/// Since the format 2 the references of series are their offsets divided by this alignment.
const SERIES_ALIGN: u64 = 16;
/// The offset of every such symbol is kept in memory.
const SYMBOL_FACTOR: usize = 32;

pub type Labels = Vec<(String, String)>;

/// A series in the index.
pub struct SeriesEntry {
    pub labels: Labels,
    pub chunks: Vec<ChunkMeta>,
}

pub struct IndexReader {
    file: Mmap,
    version: u8,
    symbols: Symbols,
    postings_table: u64,
    /// The names of labels by their symbols: there are few of them, but they are half of all the lookups.
    names: Mutex<HashMap<u32, String>>,
}

/// The table of the strings used by the index.
struct Symbols {
    /// The offsets of every [`SYMBOL_FACTOR`]th symbol in the file.
    offsets: Vec<usize>,
    count: usize,
}

impl Symbols {
    fn read(file: &[u8], off: u64) -> Result<Symbols> {
        let mut d = Decbuf::at(file, off)?;
        let end = off as usize + 4 + d.0.len();
        let count = d.be32()? as usize;
        let mut offsets = Vec::new();
        for i in 0..count {
            if i % SYMBOL_FACTOR == 0 {
                offsets.push(end - d.0.len());
            }
            d.uvarint_bytes()?;
        }
        Ok(Symbols { offsets, count })
    }

    fn lookup<'a>(&self, file: &'a [u8], symbol: u32, version: u8) -> Result<&'a [u8]> {
        let mut d = Decbuf(file);
        let symbol = symbol as usize;
        if version == FORMAT_V1 {
            d.skip(symbol)?;
            return d.uvarint_bytes();
        }
        if symbol >= self.count {
            bail!("unknown symbol offset {symbol}");
        }
        d.skip(self.offsets[symbol / SYMBOL_FACTOR])?;
        for _ in 0..symbol % SYMBOL_FACTOR {
            d.uvarint_bytes()?;
        }
        d.uvarint_bytes()
    }
}

/// Calls `f` with the name, the value and the offset of all the postings.
fn read_postings_table<'a>(mut d: Decbuf<'a>, mut f: impl FnMut(&'a [u8], &'a [u8], u64) -> Result<()>) -> Result<()> {
    for _ in 0..d.be32()? {
        if d.is_empty() {
            break;
        }
        let key_count = d.uvarint()?;
        if key_count != 2 {
            bail!("unexpected number of keys for postings offset table {key_count}");
        }
        f(d.uvarint_bytes()?, d.uvarint_bytes()?, d.uvarint()?)?;
    }
    Ok(())
}

impl IndexReader {
    pub fn open(path: &Path) -> Result<IndexReader> {
        let file = map_file(path)?;
        if file.len() < HEADER_LEN {
            return Err(invalid_size().context("index header"));
        }
        let magic = Decbuf(&file).be32()?;
        if magic != MAGIC {
            bail!("invalid magic number {magic:x}");
        }
        let version = file[4];
        if !(FORMAT_V1..=FORMAT_V3).contains(&version) {
            bail!("unknown index file version {version}");
        }
        let (symbols_offset, postings_table) = read_toc(&file).context("read TOC")?;
        let symbols = Symbols::read(&file, symbols_offset).context("read symbols")?;
        Decbuf::at(&file, postings_table)
            .and_then(|d| read_postings_table(d, |_, _, _| Ok(())))
            .context("read postings table")?;
        Ok(IndexReader { file, version, symbols, postings_table, names: Mutex::default() })
    }

    /// Appends the references of the series at `off` to `dst`.
    fn read_postings(&self, off: u64, dst: &mut Vec<u32>) -> Result<()> {
        let mut read = || {
            let mut d = Decbuf::at(&self.file, off)?;
            let n = d.be32()? as usize;
            let (refs, rest) = d.0.as_chunks::<4>();
            if refs.len() != n || !rest.is_empty() {
                let (want, got) = (4 * n, d.0.len());
                bail!("unexpected postings length, should be {want} bytes for {n} postings, got {got} bytes");
            }
            dst.extend(refs.iter().map(|r| u32::from_be_bytes(*r)));
            Ok(())
        };
        read().context("decode postings")
    }

    /// The sorted references of the series which have the label `name` with a value accepted by `is_match`.
    fn postings(&self, name: &[u8], is_match: impl Fn(&[u8]) -> bool) -> Result<Vec<u32>> {
        let mut refs = Vec::new();
        // The checksum was verified when the file was opened.
        read_postings_table(Decbuf::at_unchecked(&self.file, self.postings_table)?, |n, value, off| {
            if n == name && is_match(value) { self.read_postings(off, &mut refs) } else { Ok(()) }
        })?;
        refs.sort_unstable();
        refs.dedup();
        Ok(refs)
    }

    /// `PostingsForMatchers`: the references of the series which match `m`, in ascending order.
    pub fn select(&self, m: &RegexpMatcher) -> Result<Vec<u32>> {
        let name = m.name.as_bytes();
        if !m.is_match(b"") {
            // The pseudo label of all the series has empty name and value. Go doesn't check the values for `.+`.
            return self.postings(name, |value| m.value == ".+" || m.is_match(value));
        }
        let mut refs = self.postings(b"", <[u8]>::is_empty)?;
        if m.value != ".*" {
            // Series without the label match, too.
            let excluded = self.postings(name, |value| !m.is_match(value))?;
            refs.retain(|r| excluded.binary_search(r).is_err());
        }
        Ok(refs)
    }

    fn lookup(&self, symbol: u32) -> Result<String> {
        Ok(String::from_utf8_lossy(self.symbols.lookup(&self.file, symbol, self.version)?).into_owned())
    }

    fn lookup_name(&self, symbol: u32) -> Result<String> {
        if let Some(name) = self.names.lock().get(&symbol) {
            return Ok(name.clone());
        }
        let name = self.lookup(symbol)?;
        self.names.lock().insert(symbol, name.clone());
        Ok(name)
    }

    /// Reads the series with the given reference.
    pub fn series(&self, series: u32) -> Result<SeriesEntry> {
        let align = if self.version == FORMAT_V1 { 1 } else { SERIES_ALIGN };
        let d = Decbuf::uvarint_at(&self.file, u64::from(series) * align)?;
        self.decode_series(d).context("read series")
    }

    fn decode_series(&self, mut d: Decbuf<'_>) -> Result<SeriesEntry> {
        let mut labels = Vec::new();
        for _ in 0..d.uvarint()? {
            let mut symbol = || d.uvarint().context("read series label offsets");
            let (name, value) = (symbol()? as u32, symbol()? as u32);
            let name = self.lookup_name(name).context("lookup label name")?;
            labels.push((name, self.lookup(value).context("lookup label value")?));
        }
        let mut chunks: Vec<ChunkMeta> = Vec::new();
        for i in 0..d.uvarint()? {
            let mut read = || {
                Ok(match chunks.last() {
                    None => {
                        let min_time = d.varint()?;
                        let max_time = min_time.wrapping_add(d.uvarint()? as i64);
                        ChunkMeta { min_time, max_time, reference: d.uvarint()? }
                    }
                    Some(last) => {
                        let min_time = last.max_time.wrapping_add(d.uvarint()? as i64);
                        let max_time = min_time.wrapping_add(d.uvarint()? as i64);
                        ChunkMeta { min_time, max_time, reference: last.reference.wrapping_add_signed(d.varint()?) }
                    }
                })
            };
            let meta = read().map_err(|e: anyhow::Error| match i {
                0 => e,
                _ => e.context(format!("read meta for chunk {i}")),
            })?;
            chunks.push(meta);
        }
        Ok(SeriesEntry { labels, chunks })
    }
}

/// Reads the offsets of the symbols and of the postings table from the end of the file.
fn read_toc(file: &[u8]) -> Result<(u64, u64)> {
    let toc = file.len().checked_sub(TOC_LEN).map(|start| &file[start..]).ok_or_else(invalid_size)?;
    let (offsets, sum) = toc.split_last_chunk::<4>().ok_or_else(invalid_size)?;
    if esm_backup::crc32c(offsets) != u32::from_be_bytes(*sum) {
        bail!("read TOC: invalid checksum");
    }
    let mut d = Decbuf(offsets);
    let symbols = d.be64()?;
    // The offsets of the series, the label indexes with their table, and the postings aren't needed.
    d.skip(4 * 8)?;
    Ok((symbols, d.be64()?))
}
