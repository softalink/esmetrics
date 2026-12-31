//! The index of the cached time ranges of a query.

use anyhow::{Result, bail};
use esm_encoding::encoding::{
    marshal_int64, marshal_uint32, marshal_uint64, unmarshal_int64, unmarshal_uint32, unmarshal_uint64,
};
use esm_runtime::panicf;

use super::CACHE_VERSION;

/// The key of a cached result. It must be unique across processes sharing a persisted cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Key {
    pub prefix: u64,
    pub suffix: u64,
}

impl Key {
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        dst.push(CACHE_VERSION);
        marshal_uint64(dst, self.prefix);
        marshal_uint64(dst, self.suffix);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    start: i64,
    end: i64,
    key: Key,
}

const ENTRY_SIZE: usize = 32;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Metainfo {
    entries: Vec<Entry>,
}

impl Metainfo {
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        marshal_uint32(dst, self.entries.len() as u32);
        for e in &self.entries {
            marshal_int64(dst, e.start);
            marshal_int64(dst, e.end);
            marshal_uint64(dst, e.key.prefix);
            marshal_uint64(dst, e.key.suffix);
        }
    }

    pub fn unmarshal(src: &[u8]) -> Result<Self> {
        if src.len() < 4 {
            bail!("cannot unmarshal len(etries) from {} bytes; need at least 4 bytes", src.len());
        }
        let entries_len = unmarshal_uint32(src) as usize;
        let src = &src[4..];
        if entries_len.checked_mul(ENTRY_SIZE).is_none_or(|n| n > src.len()) {
            bail!("cannot unmarshal {entries_len} entries from {} bytes", src.len());
        }
        let (entries, tail) = src.split_at(entries_len * ENTRY_SIZE);
        if !tail.is_empty() {
            bail!("unexpected non-empty tail left; len(tail)={}", tail.len());
        }
        let entries = entries
            .as_chunks::<ENTRY_SIZE>()
            .0
            .iter()
            .map(|e| Entry {
                start: unmarshal_int64(e),
                end: unmarshal_int64(&e[8..]),
                key: Key { prefix: unmarshal_uint64(&e[16..]), suffix: unmarshal_uint64(&e[24..]) },
            })
            .collect();
        Ok(Self { entries })
    }

    pub fn covers_time_range(&self, start: i64, end: i64) -> bool {
        if start > end {
            panicf!("BUG: start cannot exceed end; got {} vs {}", start, end);
        }
        self.entries.iter().any(|e| start >= e.start && end <= e.end)
    }

    /// Returns the key of the entry covering the longest part of `[start ... end]` from `start`.
    pub fn get_best_key(&self, start: i64, end: i64) -> Option<Key> {
        if start > end {
            panicf!("BUG: start cannot exceed end; got {} vs {}", start, end);
        }
        let mut best_key = None;
        let mut d_max = 0;
        for e in &self.entries {
            if start < e.start {
                continue;
            }
            let d = if end <= e.end { end.wrapping_sub(start) } else { e.end.wrapping_sub(start) };
            if d >= d_max {
                d_max = d;
                best_key = Some(e.key);
            }
        }
        best_key
    }

    pub fn add_key(&mut self, key: Key, start: i64, end: i64) {
        if start > end {
            panicf!("BUG: start cannot exceed end; got {} vs {}", start, end);
        }
        self.entries.push(Entry { start, end, key });
        if self.entries.len() > 10 {
            // Remove old entries.
            self.entries.drain(..5);
        }
    }

    pub fn remove_key(&mut self, key: Key) {
        if let Some(i) = self.entries.iter().position(|e| e.key == key) {
            self.entries.remove(i);
        }
    }
}
