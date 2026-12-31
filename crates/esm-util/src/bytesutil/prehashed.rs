//! A sharded map of byte strings which hashes a string once, for both the shard and the slot.
use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, Hasher, RandomState};

use parking_lot::RwLock;
use xxhash_rust::xxh64::xxh64;

/// Passes through the already computed hash.
#[derive(Default)]
pub(super) struct PassHasher(u64);

impl Hasher for PassHasher {
    fn write_u64(&mut self, i: u64) {
        self.0 = i;
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("only u64 keys are used");
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// Keyed by the string hash. Colliding strings share a slot, so compare the string on a hit.
pub(super) type Shard<V> = RwLock<HashMap<u64, V, BuildHasherDefault<PassHasher>>>;

pub(super) struct Shards<V, const N: usize> {
    /// Random per map, so colliding strings can't be chosen in advance.
    seed: u64,
    pub(super) shards: [Shard<V>; N],
}

impl<V, const N: usize> Shards<V, N> {
    pub(super) fn new() -> Self {
        Self { seed: RandomState::new().hash_one(0u8), shards: std::array::from_fn(|_| Shard::default()) }
    }

    /// Returns the hash of `s` and its shard. xxHash takes a fraction of the time of the std
    /// hasher on label values, and Go's `maphash` is as fast.
    pub(super) fn shard(&self, s: &[u8]) -> (u64, &Shard<V>) {
        let h = xxh64(s, self.seed);
        // The map uses the lowest and the highest bits.
        (h, &self.shards[(h >> 32) as usize % N])
    }
}
