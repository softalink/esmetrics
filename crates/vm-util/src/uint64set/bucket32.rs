//! The middle level of the set: buckets of values sharing the high 32 bits.
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

use super::bucket16::{BITS_PER_BUCKET, Bucket16};

pub(super) struct Bucket32 {
    pub(super) hi: u32,
    /// The index of the bucket used by the last operation.
    hint: AtomicU32,
    /// The high 16 bits of every bucket in `buckets`. Always sorted.
    b16his: Vec<u16>,
    /// Boxed, so inserting a bucket moves pointers only.
    #[allow(clippy::vec_box)]
    buckets: Vec<Box<Bucket16>>,
}

impl Clone for Bucket32 {
    fn clone(&self) -> Self {
        Self { hi: self.hi, hint: AtomicU32::new(0), b16his: self.b16his.clone(), buckets: self.buckets.clone() }
    }
}

fn binary_search16(a: &[u16], x: u16) -> Result<usize, usize> {
    // Fast path for values scanned in ascending order.
    if a.last().is_some_and(|&last| last < x) {
        return Err(a.len());
    }
    a.binary_search(&x)
}

thread_local! {
    static PART_BUF: Cell<Vec<u64>> = const { Cell::new(Vec::new()) };
}

impl Bucket32 {
    pub(super) fn new(hi: u32) -> Self {
        Self { hi, hint: AtomicU32::new(0), b16his: Vec::new(), buckets: Vec::new() }
    }

    pub(super) fn len(&self) -> usize {
        self.buckets.iter().map(|b| b.len()).sum()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.buckets.iter().all(|b| b.is_empty())
    }

    pub(super) fn size_bytes(&self) -> u64 {
        let buckets: u64 = self.buckets.iter().map(|b| b.size_bytes()).sum();
        size_of::<Self>() as u64 + 2 * self.b16his.len() as u64 + buckets
    }

    fn hinted(&self, hi: u16) -> Option<usize> {
        let n = self.hint.load(Ordering::Relaxed) as usize;
        (self.b16his.get(n) == Some(&hi)).then_some(n)
    }

    fn set_hint(&self, n: usize) {
        self.hint.store(n as u32, Ordering::Relaxed);
    }

    fn get_or_create(&mut self, hi: u16) -> (usize, &mut Bucket16) {
        let n = match binary_search16(&self.b16his, hi) {
            Ok(n) => n,
            Err(n) => {
                self.b16his.insert(n, hi);
                self.buckets.insert(n, Box::default());
                n
            }
        };
        (n, &mut self.buckets[n])
    }

    #[inline]
    pub(super) fn add(&mut self, x: u32) -> bool {
        let (hi, lo) = ((x >> 16) as u16, x as u16);
        if let Some(n) = self.hinted(hi) {
            return self.buckets[n].add(lo);
        }
        let (n, b16) = self.get_or_create(hi);
        let ok = b16.add(lo);
        self.set_hint(n);
        ok
    }

    pub(super) fn add_multi(&mut self, a: &[u64]) -> usize {
        a.chunk_by(|x, y| (x >> 16) as u16 == (y >> 16) as u16)
            .map(|part| self.get_or_create((part[0] >> 16) as u16).1.add_multi(part))
            .sum()
    }

    /// Doesn't set the hint: that would thrash the cache line when many threads call it.
    pub(super) fn has(&self, x: u32) -> bool {
        let hi = (x >> 16) as u16;
        binary_search16(&self.b16his, hi).is_ok_and(|n| self.buckets[n].has(x as u16))
    }

    pub(super) fn del(&mut self, x: u32) -> bool {
        let (hi, lo) = ((x >> 16) as u16, x as u16);
        if let Some(n) = self.hinted(hi) {
            return self.buckets[n].del(lo);
        }
        let Ok(n) = binary_search16(&self.b16his, hi) else {
            return false;
        };
        self.set_hint(n);
        self.buckets[n].del(lo)
    }

    pub(super) fn union(&mut self, a: &Self) {
        for (&hi, ab) in a.b16his.iter().zip(&a.buckets) {
            match binary_search16(&self.b16his, hi) {
                Ok(n) => self.buckets[n].union(ab),
                Err(n) => {
                    self.b16his.insert(n, hi);
                    self.buckets.insert(n, ab.clone());
                }
            }
        }
    }

    /// Like [`Self::union`], but moves the missing buckets out of `a`.
    pub(super) fn union_owned(&mut self, a: Self) {
        for (hi, ab) in a.b16his.into_iter().zip(a.buckets) {
            match binary_search16(&self.b16his, hi) {
                Ok(n) => self.buckets[n].union(&ab),
                Err(n) => {
                    self.b16his.insert(n, hi);
                    self.buckets.insert(n, ab);
                }
            }
        }
    }

    pub(super) fn intersect(&mut self, a: &Self) {
        let his = std::mem::take(&mut self.b16his);
        let buckets = std::mem::take(&mut self.buckets);
        for (hi, mut b16) in his.into_iter().zip(buckets) {
            if let Ok(n) = a.b16his.binary_search(&hi) {
                b16.intersect(&a.buckets[n]);
                if !b16.is_empty() {
                    self.b16his.push(hi);
                    self.buckets.push(b16);
                }
            }
        }
        self.set_hint(0);
    }

    /// Removes the values of `a` and returns the number of removed ones. Emptied buckets are kept
    /// for reuse.
    pub(super) fn subtract(&mut self, a: &Self) -> usize {
        let mut removed = 0;
        for (&hi, ab) in a.b16his.iter().zip(&a.buckets) {
            if let Ok(n) = binary_search16(&self.b16his, hi) {
                removed += self.buckets[n].subtract(ab);
            }
        }
        removed
    }

    fn hi64(&self, hi16: u16) -> u64 {
        u64::from(self.hi) << 32 | u64::from(hi16) << 16
    }

    pub(super) fn for_each(&self, f: &mut impl FnMut(&[u64]) -> bool) -> bool {
        // Taken out of the thread-local, so `f` may call `for_each` again.
        let mut buf = PART_BUF.take();
        let mut ok = true;
        for (&hi16, b16) in self.b16his.iter().zip(&self.buckets) {
            buf.clear();
            b16.append_to(&mut buf, self.hi64(hi16));
            if !f(&buf) {
                ok = false;
                break;
            }
        }
        buf.clear();
        buf.shrink_to(BITS_PER_BUCKET);
        PART_BUF.set(buf);
        ok
    }

    pub(super) fn append_to(&self, dst: &mut Vec<u64>) {
        for (&hi16, b16) in self.b16his.iter().zip(&self.buckets) {
            b16.append_to(dst, self.hi64(hi16));
        }
    }
}
