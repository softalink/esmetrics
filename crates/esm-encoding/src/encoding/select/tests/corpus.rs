//! Synthetic blocks for comparing zstd frames. Shared by tests and `examples/frame_sizes.rs`.

/// xorshift64* generator, so that the corpus doesn't depend on anything else.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Returns a number in `0..n`.
    pub fn below(&mut self, n: usize) -> usize {
        (((self.next() >> 32) * n as u64) >> 32) as usize
    }

    /// Returns a number in `0.0..1.0`.
    pub fn uniform(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Returns a normally distributed number.
    pub fn normal(&mut self) -> f64 {
        (-2.0 * (1.0 - self.uniform()).ln()).sqrt() * (std::f64::consts::TAU * self.uniform()).cos()
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Generates the given number of items.
type Generator = fn(&mut Rng, usize) -> Vec<i64>;

pub const FAMILIES: [(&str, Generator); 14] = [
    ("noisy walk", noisy_walk),
    ("jittered counter", jittered_counter),
    ("sparse changes", sparse_changes),
    ("periodic", periodic),
    ("many decimals", many_decimals),
    ("few levels", few_levels),
    ("repeated segments", repeated_segments),
    ("bursty counter", bursty_counter),
    ("sine", sine),
    ("random with duplicates", random_with_duplicates),
    ("0/1 flapping", flapping),
    ("multiples", multiples),
    ("zero lower bits", zero_lower_bits),
    ("mix", mix),
];

/// Integers with the noise of the given scale. `cpu-only` series from TSBS look like that with `scale=1`.
pub fn walk(rng: &mut Rng, n: usize, scale: f64) -> Vec<i64> {
    let mut x = 1e7;
    (0..n)
        .map(|_| {
            x += rng.normal() * scale;
            x as i64
        })
        .collect()
}

fn noisy_walk(rng: &mut Rng, n: usize) -> Vec<i64> {
    let scale = rng.pick(&[0.5, 1.0, 2.0, 5.0, 20.0, 100.0, 1000.0, 1e6]);
    walk(rng, n, scale)
}

fn jittered_counter(rng: &mut Rng, n: usize) -> Vec<i64> {
    let step = rng.pick(&[1000, 15_000, 30, 7]);
    let jitter = rng.pick(&[0.6, 2.0, 10.0, 300.0]);
    let mut v: Vec<i64> =
        (0..n as i64).map(|i| 1_700_000_000_000 + i * step + (rng.normal() * jitter) as i64).collect();
    v.sort_unstable();
    v
}

fn sparse_changes(rng: &mut Rng, n: usize) -> Vec<i64> {
    let probability = rng.pick(&[0.001, 0.01, 0.05, 0.1, 0.3]);
    let scale = rng.pick(&[1.0, 10.0, 1000.0]);
    let mut x = 5000;
    (0..n)
        .map(|_| {
            if rng.uniform() < probability {
                x += (rng.normal() * scale) as i64;
            }
            x
        })
        .collect()
}

fn periodic(rng: &mut Rng, n: usize) -> Vec<i64> {
    let period = rng.pick(&[3, 7, 24, 60, 97, 500, 1440]);
    let scale = rng.pick(&[3.0, 50.0, 5000.0]);
    let noise = rng.pick(&[0.0, 0.0, 0.02, 0.1, 0.3]);
    let pattern: Vec<i64> = (0..period).map(|_| 1000 + (rng.normal() * scale) as i64).collect();
    (0..n).map(|i| pattern[i % period] + if rng.uniform() < noise { rng.below(5) as i64 - 2 } else { 0 }).collect()
}

fn many_decimals(rng: &mut Rng, n: usize) -> Vec<i64> {
    let multiplier = rng.pick(&[1e1, 1e2, 1e4, 1e8, 1e12]);
    let scale = rng.pick(&[0.01, 0.3, 5.0]);
    let mut x = 50.0;
    (0..n)
        .map(|_| {
            x += rng.normal() * scale;
            (x * multiplier) as i64
        })
        .collect()
}

fn few_levels(rng: &mut Rng, n: usize) -> Vec<i64> {
    let count = 1 + rng.below(12);
    let range = rng.pick(&[100, 1000, 100_000, 10_000_000]);
    let probability = rng.pick(&[1.0, 0.5, 0.1]);
    let levels: Vec<i64> = (0..count).map(|_| rng.below(range) as i64).collect();
    let mut x = levels[0];
    (0..n)
        .map(|_| {
            if rng.uniform() < probability {
                x = rng.pick(&levels);
            }
            x
        })
        .collect()
}

fn repeated_segments(rng: &mut Rng, n: usize) -> Vec<i64> {
    let scale = rng.pick(&[2.0, 50.0, 5000.0]);
    let mut x = 1_000_000;
    let mut deltas: Vec<i64> = vec![];
    while deltas.len() < n {
        if deltas.len() > 40 && rng.below(3) == 0 {
            let start = rng.below(deltas.len());
            let end = deltas.len().min(start + 10 + rng.below(60));
            deltas.extend_from_within(start..end);
        } else {
            let len = 5 + rng.below(200);
            deltas.extend((0..len).map(|_| (rng.normal() * scale) as i64));
        }
    }
    deltas[..n]
        .iter()
        .map(|d| {
            x += d;
            x
        })
        .collect()
}

fn bursty_counter(rng: &mut Rng, n: usize) -> Vec<i64> {
    let scale = rng.pick(&[1.0, 5.0, 50.0, 1000.0, 1e5]);
    let (mut x, mut is_active) = (0, true);
    (0..n)
        .map(|_| {
            is_active ^= rng.below(100) == 0;
            if is_active {
                x += (rng.normal().abs() * scale) as i64;
            }
            x
        })
        .collect()
}

fn sine(rng: &mut Rng, n: usize) -> Vec<i64> {
    let amplitude = rng.pick(&[100.0, 1e4, 1e6]);
    let noise = rng.pick(&[0.0, 0.5, 3.0]);
    (0..n).map(|i| (amplitude * (2.0 + (i as f64 / 500.0).sin()) + rng.normal() * noise) as i64).collect()
}

fn random_with_duplicates(rng: &mut Rng, n: usize) -> Vec<i64> {
    let mut v = vec![];
    while v.len() < n {
        let len = 50 + rng.below(800);
        v.extend((0..len).map(|_| (rng.next() >> 20) as i64));
        let last = v[v.len() - 1];
        v.resize(v.len() + rng.below(8), last);
    }
    v[..n].to_vec()
}

fn flapping(rng: &mut Rng, n: usize) -> Vec<i64> {
    let probability = rng.pick(&[0.01, 0.1, 0.5, 0.8]);
    let mut x = 0;
    (0..n)
        .map(|_| {
            x ^= i64::from(rng.uniform() < probability);
            x
        })
        .collect()
}

fn multiples(rng: &mut Rng, n: usize) -> Vec<i64> {
    let multiplier = rng.pick(&[2, 4, 8, 16, 10, 60]);
    let scale = rng.pick(&[0.6, 1.5, 4.0]);
    walk(rng, n, scale).into_iter().map(|x| x * multiplier).collect()
}

/// For example, the size of memory in bytes changes by whole pages.
fn zero_lower_bits(rng: &mut Rng, n: usize) -> Vec<i64> {
    let shift = 8 + rng.below(24);
    let scale = rng.pick(&[0.6, 3.0, 40.0, 3000.0]);
    walk(rng, n, scale).into_iter().map(|x| x << shift).collect()
}

/// Concatenates blocks from two other families.
fn mix(rng: &mut Rng, n: usize) -> Vec<i64> {
    let split = rng.below(n);
    let mut pick = |len| {
        let (_, generate) = FAMILIES[rng.below(FAMILIES.len() - 1)];
        generate(rng, len)
    };
    let mut v = pick(split);
    v.extend(pick(n - split));
    v
}

/// Returns a random number of items in a block. All the scales are equally likely, as well as full blocks.
pub fn random_len(rng: &mut Rng) -> usize {
    match rng.below(4) {
        0 => 8192,
        1 => 2 + rng.below(300),
        _ => 2f64.powf(1.0 + 12.0 * rng.uniform()) as usize,
    }
}
