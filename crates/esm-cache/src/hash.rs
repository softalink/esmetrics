//! A cheap hasher for integer keys which are already hashes or small identifiers.
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
pub(crate) struct MixHasher(u64);

impl Hasher for MixHasher {
    #[inline]
    fn write_u64(&mut self, i: u64) {
        // The rotation moves the well mixed high bits to where the map takes the slot index from.
        self.0 = (self.0 ^ i).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(26);
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

pub(crate) type MixBuildHasher = BuildHasherDefault<MixHasher>;
