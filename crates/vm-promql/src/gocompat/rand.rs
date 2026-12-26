//! Go's seeded `math/rand`, so that `rand(seed)` and friends return the same series.

// The constants are spelled as in the Go sources.
#![allow(clippy::excessive_precision)]

use super::math::{exp, ln};
use super::rand_tables::{FE, FN, KE, KN, RNG_COOKED, WE, WN};

const LEN: usize = 607;
const TAP: usize = 273;

pub(crate) struct Rand {
    vec: [i64; LEN],
    tap: usize,
    feed: usize,
}

fn seedrand(x: i32) -> i32 {
    let hi = x / 44488;
    let lo = x % 44488;
    let x = 48271 * lo - 3399 * hi;
    if x < 0 { x + i32::MAX } else { x }
}

impl Rand {
    /// `rand.New(rand.NewSource(seed))`
    pub(crate) fn new(seed: i64) -> Self {
        let mut seed = seed % i64::from(i32::MAX);
        if seed < 0 {
            seed += i64::from(i32::MAX);
        }
        if seed == 0 {
            seed = 89_482_311;
        }
        let mut x = seed as i32;
        let mut vec = [0; LEN];
        for i in -20..LEN as i32 {
            x = seedrand(x);
            if i >= 0 {
                let mut u = i64::from(x) << 40;
                x = seedrand(x);
                u ^= i64::from(x) << 20;
                x = seedrand(x);
                u ^= i64::from(x);
                vec[i as usize] = u ^ RNG_COOKED[i as usize];
            }
        }
        Self { vec, tap: 0, feed: LEN - TAP }
    }

    fn int63(&mut self) -> i64 {
        self.tap = if self.tap == 0 { LEN - 1 } else { self.tap - 1 };
        self.feed = if self.feed == 0 { LEN - 1 } else { self.feed - 1 };
        let x = self.vec[self.feed].wrapping_add(self.vec[self.tap]);
        self.vec[self.feed] = x;
        x & i64::MAX
    }

    fn uint32(&mut self) -> u32 {
        (self.int63() >> 31) as u32
    }

    pub(crate) fn float64(&mut self) -> f64 {
        loop {
            let f = self.int63() as f64 / 9.223372036854775808e18;
            if f != 1.0 {
                return f;
            }
        }
    }

    pub(crate) fn norm_float64(&mut self) -> f64 {
        const RN: f64 = 3.442619855899;
        loop {
            let j = self.uint32() as i32;
            let i = (j & 0x7f) as usize;
            let mut x = f64::from(j) * f64::from(WN[i]);
            if j.unsigned_abs() < KN[i] {
                return x;
            }
            if i == 0 {
                loop {
                    x = -ln(self.float64()) * (1.0 / RN);
                    let y = -ln(self.float64());
                    if y + y >= x * x {
                        break;
                    }
                }
                return if j > 0 { RN + x } else { -RN - x };
            }
            if FN[i] + (self.float64() as f32) * (FN[i - 1] - FN[i]) < exp(-0.5 * x * x) as f32 {
                return x;
            }
        }
    }

    pub(crate) fn exp_float64(&mut self) -> f64 {
        const RE: f64 = 7.69711747013104972;
        loop {
            let j = self.uint32();
            let i = (j & 0xff) as usize;
            let x = f64::from(j) * f64::from(WE[i]);
            if j < KE[i] {
                return x;
            }
            if i == 0 {
                return RE - ln(self.float64());
            }
            if FE[i] + (self.float64() as f32) * (FE[i - 1] - FE[i]) < exp(-x) as f32 {
                return x;
            }
        }
    }
}
