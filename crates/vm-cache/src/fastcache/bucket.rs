//! One of the 512 independent ring buffers of the cache.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;

use super::{CHUNK_SIZE, Stats};
use crate::hash::MixBuildHasher;

const BUCKET_SIZE_BITS: u32 = 40;
const GEN_SIZE_BITS: u32 = 64 - BUCKET_SIZE_BITS;
pub(super) const MAX_GEN: u64 = (1 << GEN_SIZE_BITS) - 1;
pub(super) const MAX_BUCKET_SIZE: u64 = 1 << BUCKET_SIZE_BITS;

const CHUNK: u64 = CHUNK_SIZE as u64;

pub(super) type Chunk = Box<[u8; CHUNK_SIZE]>;

pub(super) fn new_chunk() -> Chunk {
    // Zeroed memory from the allocator, so untouched pages cost nothing.
    vec![0; CHUNK_SIZE].into_boxed_slice().try_into().expect("the length is CHUNK_SIZE")
}

/// Maps `hash(k)` to the position of the `(k, v)` pair in the chunks.
pub(super) type Map = HashMap<u64, u64, MixBuildHasher>;

#[derive(Default)]
pub(super) struct Inner {
    /// A ring buffer of encoded `(k, v)` pairs.
    pub(super) chunks: Vec<Option<Chunk>>,
    pub(super) m: Map,
    /// The generation of the chunks.
    pub(super) generation: u64,
    /// The position in the chunks for writing the next pair.
    pub(super) idx: u64,
}

/// Reports whether the entry of the map value `v` hasn't been overwritten yet.
fn is_live(v: u64, generation_now: u64, idx_now: u64) -> bool {
    let gen_now = generation_now & MAX_GEN;
    let generation = v >> BUCKET_SIZE_BITS;
    let idx = v & (MAX_BUCKET_SIZE - 1);
    generation == gen_now && idx < idx_now
        || (generation + 1 == gen_now || generation == MAX_GEN && gen_now == 1) && idx >= idx_now
}

impl Inner {
    /// Drops the overwritten entries from the map.
    pub(super) fn clean(&mut self) {
        let (generation, idx) = (self.generation, self.idx);
        let before = self.m.len();
        self.m.retain(|_, &mut v| is_live(v, generation, idx));
        if self.m.len() < before {
            self.m.shrink_to_fit();
        }
    }
}

#[derive(Default)]
pub(super) struct Bucket {
    pub(super) inner: RwLock<Inner>,
    get_calls: AtomicU64,
    set_calls: AtomicU64,
    misses: AtomicU64,
    collisions: AtomicU64,
    corruptions: AtomicU64,
}

impl Bucket {
    pub(super) fn new(max_bytes: u64) -> Self {
        assert!(max_bytes != 0, "maxBytes cannot be zero");
        assert!(max_bytes < MAX_BUCKET_SIZE, "too big maxBytes={max_bytes}; should be smaller than {MAX_BUCKET_SIZE}");
        let b = Self::default();
        b.inner.write().chunks.resize_with(max_bytes.div_ceil(CHUNK) as usize, || None);
        b.reset();
        b
    }

    pub(super) fn reset(&self) {
        let mut b = self.inner.write();
        b.chunks.iter_mut().for_each(|c| *c = None);
        b.m = Map::default();
        b.idx = 0;
        b.generation = 1;
        for c in [&self.get_calls, &self.set_calls, &self.misses, &self.collisions, &self.corruptions] {
            c.store(0, Ordering::Relaxed);
        }
    }

    pub(super) fn update_stats(&self, s: &mut Stats) {
        s.get_calls += self.get_calls.load(Ordering::Relaxed);
        s.set_calls += self.set_calls.load(Ordering::Relaxed);
        s.misses += self.misses.load(Ordering::Relaxed);
        s.collisions += self.collisions.load(Ordering::Relaxed);
        s.corruptions += self.corruptions.load(Ordering::Relaxed);

        let b = self.inner.read();
        s.entries_count += b.m.len() as u64;
        s.bytes_size += b.chunks.iter().filter(|c| c.is_some()).count() as u64 * CHUNK;
        s.max_bytes_size += b.chunks.len() as u64 * CHUNK;
    }

    pub(super) fn set(&self, k: &[u8], v: &[u8], h: u64) {
        self.set_calls.fetch_add(1, Ordering::Relaxed);
        // Lengths are encoded with 2 bytes and the entry must fit a chunk.
        let kv_len = 4 + k.len() as u64 + v.len() as u64;
        if k.len() >= 1 << 16 || v.len() >= 1 << 16 || kv_len >= CHUNK {
            return;
        }
        let mut header = [0; 4];
        header[..2].copy_from_slice(&(k.len() as u16).to_be_bytes());
        header[2..].copy_from_slice(&(v.len() as u16).to_be_bytes());

        let mut guard = self.inner.write();
        let b = &mut *guard;
        let mut need_clean = false;
        let mut idx = b.idx;
        let mut idx_new = idx + kv_len;
        let mut chunk_idx = idx / CHUNK;
        let chunk_idx_new = idx_new / CHUNK;
        if chunk_idx_new > chunk_idx {
            if chunk_idx_new >= b.chunks.len() as u64 {
                idx = 0;
                idx_new = kv_len;
                chunk_idx = 0;
                b.generation += 1;
                if b.generation & MAX_GEN == 0 {
                    b.generation += 1;
                }
                need_clean = true;
            } else {
                idx = chunk_idx_new * CHUNK;
                idx_new = idx + kv_len;
                chunk_idx = chunk_idx_new;
            }
        }
        let chunk = b.chunks[chunk_idx as usize].get_or_insert_with(new_chunk);
        let mut at = (idx % CHUNK) as usize;
        for part in [&header[..], k, v] {
            chunk[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        b.m.insert(h, idx | (b.generation << BUCKET_SIZE_BITS));
        b.idx = idx_new;
        if need_clean {
            b.clean();
        }
    }

    /// Looks up `k`, appends its value to `dst` if given, and returns true if found.
    pub(super) fn get(&self, dst: Option<&mut Vec<u8>>, k: &[u8], h: u64) -> bool {
        self.get_calls.fetch_add(1, Ordering::Relaxed);
        let found = self.lookup(dst, k, h);
        if !found {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        found
    }

    fn lookup(&self, dst: Option<&mut Vec<u8>>, k: &[u8], h: u64) -> bool {
        let b = self.inner.read();
        let Some(&v) = b.m.get(&h) else {
            return false;
        };
        if v == 0 || !is_live(v, b.generation, b.idx) {
            return false;
        }
        match Self::entry(&b, v & (MAX_BUCKET_SIZE - 1)) {
            // Corrupted data loaded from file.
            None => {
                self.corruptions.fetch_add(1, Ordering::Relaxed);
                false
            }
            Some((key, _)) if key != k => {
                self.collisions.fetch_add(1, Ordering::Relaxed);
                false
            }
            Some((_, value)) => {
                if let Some(dst) = dst {
                    dst.extend_from_slice(value);
                }
                true
            }
        }
    }

    /// The key and the value stored at `idx`.
    fn entry(b: &Inner, idx: u64) -> Option<(&[u8], &[u8])> {
        let chunk = b.chunks.get((idx / CHUNK) as usize)?.as_deref()?;
        let at = (idx % CHUNK) as usize;
        if at + 4 >= CHUNK_SIZE {
            return None;
        }
        let key_len = usize::from(u16::from_be_bytes([chunk[at], chunk[at + 1]]));
        let val_len = usize::from(u16::from_be_bytes([chunk[at + 2], chunk[at + 3]]));
        let start = at + 4;
        if start + key_len + val_len >= CHUNK_SIZE {
            return None;
        }
        Some(chunk[start..start + key_len + val_len].split_at(key_len))
    }

    pub(super) fn del(&self, h: u64) {
        self.inner.write().m.remove(&h);
    }

    #[cfg(test)]
    pub(super) fn generation(&self) -> u64 {
        self.inner.read().generation
    }
}
