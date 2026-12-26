//! Values exceeding 64KiB, split into subvalues.
use std::sync::atomic::Ordering;

use xxhash_rust::xxh64::xxh64;

use super::{CHUNK_SIZE, Cache, hash};

/// 16 bytes are for the subkey, 4 for the lengths and 1 is an implementation detail.
const MAX_SUBVALUE_LEN: usize = CHUNK_SIZE - 16 - 4 - 1;

/// 16 bytes are for the hash and the value length, 4 for the lengths.
const MAX_KEY_LEN: usize = CHUNK_SIZE - 16 - 4 - 1;

/// Upfront allocation limit, since the value length may come from a corrupted cache.
const MAX_RESERVE: u64 = 64 << 20;

fn subkey(value_hash: u64, i: u64) -> [u8; 16] {
    let mut key = [0; 16];
    key[..8].copy_from_slice(&value_hash.to_be_bytes());
    key[8..].copy_from_slice(&i.to_be_bytes());
    key
}

impl Cache {
    /// Stores `(k, v)` where `v` may exceed 64KiB. Read it with [`Cache::get_big`].
    pub fn set_big(&self, k: &[u8], v: &[u8]) {
        self.set_big_hashed(k, v, hash(k));
    }

    pub(crate) fn set_big_hashed(&self, k: &[u8], v: &[u8], h: u64) {
        self.big_stats.set_big_calls.fetch_add(1, Ordering::Relaxed);
        if k.len() > MAX_KEY_LEN {
            self.big_stats.too_big_key_errors.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let value_hash = xxh64(v, 0);
        for (i, subvalue) in v.chunks(MAX_SUBVALUE_LEN).enumerate() {
            self.set(&subkey(value_hash, i as u64), subvalue);
        }
        // The metavalue consists of the value hash and length.
        self.set_hashed(k, &subkey(value_hash, v.len() as u64), h);
    }

    /// Appends the value of `k` stored via [`Cache::set_big`] to `dst`.
    pub fn get_big(&self, dst: &mut Vec<u8>, k: &[u8]) {
        self.get_big_hashed(dst, k, hash(k));
    }

    pub(crate) fn get_big_hashed(&self, dst: &mut Vec<u8>, k: &[u8], h: u64) {
        self.big_stats.get_big_calls.fetch_add(1, Ordering::Relaxed);
        let mut meta = Vec::with_capacity(16);
        self.get_hashed(&mut meta, k, h);
        if meta.is_empty() {
            return;
        }
        let Ok(meta) = <[u8; 16]>::try_from(meta) else {
            self.big_stats.invalid_metavalue_errors.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let meta = u128::from_be_bytes(meta);
        let (value_hash, value_len) = ((meta >> 64) as u64, meta as u64);

        // Collect the result from the subvalues.
        let start = dst.len();
        dst.reserve(value_len.min(MAX_RESERVE) as usize);
        let mut i = 0;
        while ((dst.len() - start) as u64) < value_len {
            let before = dst.len();
            self.get(dst, &subkey(value_hash, i));
            i += 1;
            if dst.len() == before {
                dst.truncate(start);
                return;
            }
        }

        let value = &dst[start..];
        let error = if value.len() as u64 != value_len {
            &self.big_stats.invalid_value_len_errors
        } else if xxh64(value, 0) != value_hash {
            &self.big_stats.invalid_value_hash_errors
        } else {
            return;
        };
        error.fetch_add(1, Ordering::Relaxed);
        dst.truncate(start);
    }
}
