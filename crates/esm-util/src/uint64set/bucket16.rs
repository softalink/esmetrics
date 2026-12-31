//! The lowest level of the set: up to 2^16 values as a small pool or a bitmap.

pub(super) const BITS_PER_BUCKET: usize = 1 << 16;
pub(super) const WORDS_PER_BUCKET: usize = BITS_PER_BUCKET / 64;
const SMALL_POOL_SIZE: usize = 56;

type Bits = Box<[u64; WORDS_PER_BUCKET]>;

fn new_bits() -> Bits {
    // Allocated on the heap without copying through the stack.
    vec![0; WORDS_PER_BUCKET].into_boxed_slice().try_into().expect("the length is WORDS_PER_BUCKET")
}

#[inline]
fn word_and_mask(x: u16) -> (usize, u64) {
    (usize::from(x / 64), 1 << (x & 63))
}

/// Values are kept unsorted in `small_pool` until it overflows; then they move to `bits`.
#[derive(Clone)]
pub(super) struct Bucket16 {
    bits: Option<Bits>,
    small_pool: [u16; SMALL_POOL_SIZE],
    small_pool_len: u8,
}

impl Default for Bucket16 {
    fn default() -> Self {
        Self { bits: None, small_pool: [0; SMALL_POOL_SIZE], small_pool_len: 0 }
    }
}

impl Bucket16 {
    fn small(&self) -> &[u16] {
        &self.small_pool[..usize::from(self.small_pool_len)]
    }

    pub(super) fn is_empty(&self) -> bool {
        match &self.bits {
            Some(bits) => bits.iter().all(|&w| w == 0),
            None => self.small_pool_len == 0,
        }
    }

    pub(super) fn len(&self) -> usize {
        match &self.bits {
            Some(bits) => bits.iter().map(|w| w.count_ones() as usize).sum(),
            None => usize::from(self.small_pool_len),
        }
    }

    pub(super) fn size_bytes(&self) -> u64 {
        let bits = if self.bits.is_some() { size_of::<[u64; WORDS_PER_BUCKET]>() } else { 0 };
        (size_of::<Self>() + bits) as u64
    }

    #[inline]
    pub(super) fn add(&mut self, x: u16) -> bool {
        let Some(bits) = &mut self.bits else {
            return self.add_to_small_pool(x);
        };
        let (w, mask) = word_and_mask(x);
        let ok = bits[w] & mask == 0;
        bits[w] |= mask;
        ok
    }

    /// Adds the low 16 bits of every item and returns the number of new values.
    pub(super) fn add_multi(&mut self, a: &[u64]) -> usize {
        if self.bits.is_none() {
            if usize::from(self.small_pool_len) + a.len() <= SMALL_POOL_SIZE {
                return a.iter().map(|&x| usize::from(self.add_to_small_pool(x as u16))).sum();
            }
            self.switch_to_bits();
        }
        let bits = self.bits.as_mut().expect("switched to bits");
        let mut count = 0;
        for &x in a {
            let (w, mask) = word_and_mask(x as u16);
            count += usize::from(bits[w] & mask == 0);
            bits[w] |= mask;
        }
        count
    }

    fn add_to_small_pool(&mut self, x: u16) -> bool {
        if self.small().contains(&x) {
            return false;
        }
        let n = usize::from(self.small_pool_len);
        if n < SMALL_POOL_SIZE {
            self.small_pool[n] = x;
            self.small_pool_len += 1;
            return true;
        }
        self.switch_to_bits();
        self.add(x)
    }

    fn switch_to_bits(&mut self) {
        let mut bits = new_bits();
        for &x in self.small() {
            let (w, mask) = word_and_mask(x);
            bits[w] |= mask;
        }
        self.small_pool_len = 0;
        self.bits = Some(bits);
    }

    #[inline]
    pub(super) fn has(&self, x: u16) -> bool {
        match &self.bits {
            Some(bits) => {
                let (w, mask) = word_and_mask(x);
                bits[w] & mask != 0
            }
            None => self.small().contains(&x),
        }
    }

    pub(super) fn del(&mut self, x: u16) -> bool {
        if let Some(bits) = &mut self.bits {
            let (w, mask) = word_and_mask(x);
            let ok = bits[w] & mask != 0;
            bits[w] &= !mask;
            return ok;
        }
        let Some(i) = self.small().iter().position(|&v| v == x) else {
            return false;
        };
        self.small_pool.copy_within(i + 1..usize::from(self.small_pool_len), i);
        self.small_pool_len -= 1;
        true
    }

    pub(super) fn union(&mut self, a: &Self) {
        match (&mut self.bits, &a.bits) {
            (Some(bits), Some(abits)) => bits.iter_mut().zip(abits.iter()).for_each(|(w, a)| *w |= a),
            (None, Some(abits)) => {
                // Take the bitmap of `a` and add the few own values to it.
                let mut bits = abits.clone();
                for &x in self.small() {
                    let (w, mask) = word_and_mask(x);
                    bits[w] |= mask;
                }
                self.small_pool_len = 0;
                self.bits = Some(bits);
            }
            (_, None) => {
                for &x in a.small() {
                    self.add(x);
                }
            }
        }
    }

    pub(super) fn intersect(&mut self, a: &Self) {
        if let (Some(bits), Some(abits)) = (&mut self.bits, &a.bits) {
            bits.iter_mut().zip(abits.iter()).for_each(|(w, a)| *w &= a);
            return;
        }
        if self.bits.is_none() {
            let mut n = 0;
            for i in 0..usize::from(self.small_pool_len) {
                let x = self.small_pool[i];
                if a.has(x) {
                    self.small_pool[n] = x;
                    n += 1;
                }
            }
            self.small_pool_len = n as u8;
            return;
        }
        // `a` is a small pool: the result fits a small pool too.
        let mut res = Self::default();
        for &x in a.small() {
            if self.has(x) {
                res.add_to_small_pool(x);
            }
        }
        *self = res;
    }

    /// Removes the values of `a` and returns the number of removed ones.
    pub(super) fn subtract(&mut self, a: &Self) -> usize {
        match (&mut self.bits, &a.bits) {
            (Some(bits), Some(abits)) => bits
                .iter_mut()
                .zip(abits.iter())
                .map(|(w, a)| {
                    let removed = (*w & a).count_ones() as usize;
                    *w &= !a;
                    removed
                })
                .sum(),
            (_, None) => a.small().iter().map(|&x| usize::from(self.del(x))).sum(),
            (None, Some(_)) => {
                let old_len = usize::from(self.small_pool_len);
                let mut n = 0;
                for i in 0..old_len {
                    let x = self.small_pool[i];
                    if !a.has(x) {
                        self.small_pool[n] = x;
                        n += 1;
                    }
                }
                self.small_pool_len = n as u8;
                old_len - n
            }
        }
    }

    /// Appends the values combined with the high bits `hi64` to `dst` in ascending order.
    pub(super) fn append_to(&self, dst: &mut Vec<u64>, hi64: u64) {
        match &self.bits {
            Some(bits) => {
                for (i, &word) in bits.iter().enumerate() {
                    let base = hi64 | (i as u64 * 64);
                    let mut word = word;
                    while word != 0 {
                        dst.push(base | u64::from(word.trailing_zeros()));
                        word &= word - 1;
                    }
                }
            }
            None => {
                // Sort a copy, since concurrent readers may share the bucket.
                let mut sorted = self.small_pool;
                let sorted = &mut sorted[..usize::from(self.small_pool_len)];
                sorted.sort_unstable();
                dst.extend(sorted.iter().map(|&x| hi64 | u64::from(x)));
            }
        }
    }
}
