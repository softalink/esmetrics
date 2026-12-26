//! `lib/uint64set`: a fast set for semi-sparse `u64` values such as metric IDs.
mod bucket16;
mod bucket32;
#[cfg(test)]
mod tests;

use anyhow::{Result, bail};
use bucket32::Bucket32;

/// A set of `u64`.
#[derive(Clone, Default)]
pub struct Set {
    items_count: usize,
    /// Sorted by `hi`, so reading never needs to mutate the set.
    buckets: Vec<Bucket32>,
}

impl Set {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads a set written by [`Set::marshal`] and returns it with the remaining bytes of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        let Some((len, src)) = src.split_first_chunk::<8>() else {
            bail!("cannot unmarshal uint64set; got {} bytes; want at least 8 bytes", src.len());
        };
        let len = u64::from_be_bytes(*len);
        if (src.len() as u64 / 8) < len {
            bail!("cannot unmarshal uint64set; got {} bytes; want at least {} bytes", src.len(), len.wrapping_mul(8));
        }
        let (items, tail) = src.split_at(len as usize * 8);
        let mut s = Self::default();
        for e in items.chunks_exact(8) {
            s.add(u64::from_be_bytes(e.try_into().expect("8 bytes")));
        }
        Ok((s, tail))
    }

    /// Appends the length and the sorted items of the set to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        dst.reserve(8 + 8 * self.len());
        dst.extend_from_slice(&(self.len() as u64).to_be_bytes());
        self.for_each(|part| {
            for e in part {
                dst.extend_from_slice(&e.to_be_bytes());
            }
            true
        });
    }

    /// Returns an estimate of the set size in RAM.
    pub fn size_bytes(&self) -> u64 {
        size_of::<Self>() as u64 + self.buckets.iter().map(Bucket32::size_bytes).sum::<u64>()
    }

    /// Returns the number of distinct values in the set.
    pub fn len(&self) -> usize {
        self.items_count
    }

    pub fn is_empty(&self) -> bool {
        self.items_count == 0
    }

    fn bucket(&self, hi: u32) -> Option<&Bucket32> {
        // Most sets have a single bucket.
        self.buckets.iter().find(|b| b.hi == hi)
    }

    #[inline]
    fn bucket_index(&self, hi: u32) -> Result<usize, usize> {
        match self.buckets.first() {
            Some(b) if b.hi == hi => Ok(0),
            _ => self.buckets.binary_search_by_key(&hi, |b| b.hi),
        }
    }

    fn get_or_create(&mut self, hi: u32) -> &mut Bucket32 {
        let n = self.bucket_index(hi).unwrap_or_else(|n| {
            self.buckets.insert(n, Bucket32::new(hi));
            n
        });
        &mut self.buckets[n]
    }

    /// Adds `x` to the set.
    #[inline]
    pub fn add(&mut self, x: u64) {
        if self.get_or_create((x >> 32) as u32).add(x as u32) {
            self.items_count += 1;
        }
    }

    /// Adds all the items of `a`. It is faster than [`Set::add`] per item for clustered values.
    pub fn add_multi(&mut self, a: &[u64]) {
        for part in a.chunk_by(|x, y| x >> 32 == y >> 32) {
            self.items_count += self.get_or_create((part[0] >> 32) as u32).add_multi(part);
        }
    }

    /// Returns true if `x` is in the set.
    #[inline]
    pub fn has(&self, x: u64) -> bool {
        self.bucket((x >> 32) as u32).is_some_and(|b| b.has(x as u32))
    }

    /// Deletes `x` from the set.
    pub fn del(&mut self, x: u64) {
        if let Ok(n) = self.bucket_index((x >> 32) as u32)
            && self.buckets[n].del(x as u32)
        {
            self.items_count -= 1;
        }
    }

    /// Appends all the items to `dst` in ascending order.
    pub fn append_to(&self, dst: &mut Vec<u64>) {
        dst.reserve(self.len());
        for b in &self.buckets {
            b.append_to(dst);
        }
    }

    fn fix_items_count(&mut self) {
        self.items_count = self.buckets.iter().map(Bucket32::len).sum();
    }

    /// Adds all the items of `a`.
    pub fn union(&mut self, a: &Self) {
        if a.is_empty() {
            return;
        }
        if self.is_empty() {
            *self = a.clone();
            return;
        }
        for ab in &a.buckets {
            match self.bucket_index(ab.hi) {
                Ok(n) => self.buckets[n].union(ab),
                Err(n) => self.buckets.insert(n, ab.clone()),
            }
        }
        self.fix_items_count();
    }

    /// Like [`Set::union`], but reuses the memory of `a`.
    pub fn union_may_own(&mut self, a: Self) {
        if a.is_empty() {
            return;
        }
        if self.is_empty() {
            *self = a;
            return;
        }
        for ab in a.buckets {
            match self.bucket_index(ab.hi) {
                Ok(n) => self.buckets[n].union_owned(ab),
                Err(n) => self.buckets.insert(n, ab),
            }
        }
        self.fix_items_count();
    }

    /// Removes all the items missing in `a`.
    pub fn intersect(&mut self, a: &Self) {
        if self.is_empty() || a.is_empty() {
            *self = Self::default();
            return;
        }
        self.buckets.retain_mut(|b| {
            let Some(ab) = a.bucket(b.hi) else {
                return false;
            };
            b.intersect(ab);
            !b.is_empty()
        });
        self.fix_items_count();
    }

    /// Removes all the items of `a`.
    pub fn subtract(&mut self, a: &Self) {
        if self.is_empty() || a.is_empty() {
            return;
        }
        for ab in &a.buckets {
            if let Ok(n) = self.bucket_index(ab.hi) {
                self.buckets[n].subtract(ab);
            }
        }
        self.fix_items_count();
    }

    /// Calls `f` for parts of the set in ascending order until it returns false.
    pub fn for_each(&self, mut f: impl FnMut(&[u64]) -> bool) {
        for b in &self.buckets {
            if !b.for_each(&mut f) {
                return;
            }
        }
    }
}

impl PartialEq for Set {
    fn eq(&self, a: &Self) -> bool {
        if self.len() != a.len() {
            return false;
        }
        let mut equal = true;
        a.for_each(|part| {
            equal = part.iter().all(|&x| self.has(x));
            equal
        });
        equal
    }
}

impl Eq for Set {}

impl std::fmt::Debug for Set {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Set{{len: {}}}", self.len())
    }
}
