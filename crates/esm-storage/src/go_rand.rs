//! Test-only port of Go `math/rand`, so that ported tests see exactly the same input as the Go originals.
//!
//! `testdata/go_rand.bin` holds `rngCooked`, `kn`, `wn` and `fn` extracted from `$GOROOT/src/math/rand`.
//! It is shared with the port in `esm-encoding`, which is private to its tests.
const LEN: usize = 607;
const TAP: usize = 273;
const TABLES: &[u8; LEN * 8 + 3 * 128 * 4] = include_bytes!("../testdata/go_rand.bin");

fn word(offset: usize, i: usize) -> [u8; 4] {
    TABLES[offset + i * 4..][..4].try_into().unwrap()
}
fn kn(i: usize) -> u32 {
    u32::from_le_bytes(word(LEN * 8, i))
}
fn wn(i: usize) -> f32 {
    f32::from_le_bytes(word(LEN * 8 + 512, i))
}
fn fn_(i: usize) -> f32 {
    f32::from_le_bytes(word(LEN * 8 + 1024, i))
}

fn seedrand(x: i32) -> i32 {
    let x = 48271 * (x % 44488) - 3399 * (x / 44488);
    if x < 0 { x + i32::MAX } else { x }
}

/// `rand.New(rand.NewSource(seed))`
pub struct Rand {
    tap: usize,
    feed: usize,
    vec: Vec<i64>,
}

impl Rand {
    pub fn new(seed: i64) -> Self {
        let mut seed = seed % i64::from(i32::MAX);
        if seed < 0 {
            seed += i64::from(i32::MAX);
        }
        if seed == 0 {
            seed = 89_482_311;
        }
        let mut x = seed as i32;
        let mut next = || {
            x = seedrand(x);
            i64::from(x)
        };
        for _ in 0..20 {
            next();
        }
        let vec = (0..LEN)
            .map(|i| {
                let u = (next() << 40) ^ (next() << 20) ^ next();
                u ^ i64::from_le_bytes(TABLES[i * 8..][..8].try_into().unwrap())
            })
            .collect();
        Self { tap: 0, feed: LEN - TAP, vec }
    }

    pub fn int63(&mut self) -> i64 {
        self.tap = (self.tap + LEN - 1) % LEN;
        self.feed = (self.feed + LEN - 1) % LEN;
        let x = self.vec[self.feed].wrapping_add(self.vec[self.tap]);
        self.vec[self.feed] = x;
        x & i64::MAX
    }

    /// `Intn` for `n` which fits `i32`.
    pub fn intn(&mut self, n: usize) -> usize {
        let n = i32::try_from(n).unwrap();
        let mut int31 = || (self.int63() >> 32) as i32;
        if n & (n - 1) == 0 {
            return (int31() & (n - 1)) as usize;
        }
        let max = ((1u32 << 31) - 1 - (1u32 << 31) % n as u32) as i32;
        loop {
            let v = int31();
            if v <= max {
                return (v % n) as usize;
            }
        }
    }

    /// `Int63n`
    pub fn int63n(&mut self, n: i64) -> i64 {
        if n & (n - 1) == 0 {
            return self.int63() & (n - 1);
        }
        let max = i64::MAX - ((1_u64 << 63) % n as u64) as i64;
        loop {
            let v = self.int63();
            if v <= max {
                return v % n;
            }
        }
    }

    pub fn float64(&mut self) -> f64 {
        loop {
            let f = self.int63() as f64 / (1u64 << 63) as f64;
            if f != 1.0 {
                return f;
            }
        }
    }

    pub fn norm_float64(&mut self) -> f64 {
        const RN: f64 = 3.442_619_855_899;
        loop {
            let j = (self.int63() >> 31) as u32 as i32;
            let i = (j & 0x7f) as usize;
            let mut x = f64::from(j) * f64::from(wn(i));
            if j.unsigned_abs() < kn(i) {
                return x;
            }
            if i == 0 {
                loop {
                    x = -self.float64().ln() * (1.0 / RN);
                    let y = -self.float64().ln();
                    if y + y >= x * x {
                        break;
                    }
                }
                return if j > 0 { RN + x } else { -RN - x };
            }
            if fn_(i) + self.float64() as f32 * (fn_(i - 1) - fn_(i)) < (-0.5 * x * x).exp() as f32 {
                return x;
            }
        }
    }
}

/// Reference values come from `go run` with Go 1.27.5.
#[test]
fn matches_go() {
    let mut r = Rand::new(1);
    assert_eq!([r.int63(), r.int63(), r.int63()], [5577006791947779410, 8674665223082153551, 6129484611666145821]);
    let s = (0..100_000).fold(0.0, |s, _| s * 0.5 + r.norm_float64());
    assert_eq!(s, 0.6166867733979848);
    let mut r = Rand::new(1);
    assert_eq!([r.intn(10), r.intn(16), r.intn(1_000_003)], [1, 15, 127566]);
    let mut r = Rand::new(1);
    assert_eq!([r.int63n(1000), r.int63n(1 << 20), r.int63n((1 << 62) + 1)], [410, 988751, 4037200794235010051]);
}
