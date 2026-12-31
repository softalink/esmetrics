//! Compares marshaled blocks with plain zstd levels:
//! `cargo run --release -p esm-encoding --example frame_sizes [items_per_block]`.
//!
//! `marshal` and `unmarshal` cover the whole path between integers and bytes, while the other columns
//! show zstd alone. All the times are in ns/sample.
use std::hint::black_box;
use std::time::Instant;

use esm_encoding::encoding::{marshal_values, marshal_var_int64s, unmarshal_values_to};
use esm_encoding::zstd;

#[path = "../src/encoding/select/tests/corpus.rs"]
#[allow(dead_code)]
mod corpus;

const BLOCKS: usize = 60;
const ROUNDS: usize = 7;

/// Returns the best time of several runs in ns/sample.
fn measure(samples: usize, mut f: impl FnMut()) -> f64 {
    let best = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .min();
    best.unwrap_or_default().as_nanos() as f64 / samples as f64
}

/// Returns the varints that zstd gets for `a`.
fn varints(a: &[i64]) -> Vec<u8> {
    let deltas = |a: &[i64]| a.windows(2).map(|w| w[1] - w[0]).collect::<Vec<i64>>();
    let mut d = deltas(a);
    if d.iter().all(|&d| d >= 0) {
        d = [&d[..1], &deltas(&d)].concat();
    }
    let mut b = vec![];
    marshal_var_int64s(&mut b, &d);
    b
}

fn report(name: &str, blocks: &[Vec<i64>]) {
    let samples: usize = blocks.iter().map(Vec::len).sum();
    let bits = |size: usize| size as f64 * 8.0 / samples as f64;
    let mut line = format!("{name:22}");
    let raw: Vec<Vec<u8>> = blocks.iter().map(|a| varints(a)).collect();
    let mut buf = vec![];
    for level in 1..=5 {
        let mut size = 0;
        let ns = measure(samples, || {
            size = 0;
            for b in &raw {
                buf.clear();
                zstd::compress_level(&mut buf, b, level);
                size += buf.len();
            }
        });
        line += &format!(" | L{level} {:6.3}b {ns:5.2}", bits(size));
    }
    let mut encoded = vec![];
    let ns = measure(samples, || {
        for a in blocks {
            buf.clear();
            black_box(marshal_values(&mut buf, a, 64));
        }
    });
    for a in blocks {
        let mut b = vec![];
        let (mt, first) = marshal_values(&mut b, a, 64);
        encoded.push((b, mt, first, a.len()));
    }
    line += &format!(" | marshal {:6.3}b {ns:5.2}", bits(encoded.iter().map(|e| e.0.len()).sum()));
    let mut items = vec![0; blocks.iter().map(Vec::len).max().unwrap_or(0)];
    let ns = measure(samples, || {
        for (b, mt, first, n) in &encoded {
            unmarshal_values_to(&mut items[..*n], b, *mt, *first).expect("valid block");
            black_box(&items);
        }
    });
    println!("{line} | unmarshal {ns:5.2}");
}

fn main() {
    let n = std::env::args().nth(1).map_or(8192, |s| s.parse().expect("items per block"));
    let mut rng = corpus::Rng::new(1);
    let blocks: Vec<_> = (0..BLOCKS).map(|_| corpus::walk(&mut rng, n, 1.0)).collect();
    report("walk, scale=1", &blocks);
    for (name, generate) in corpus::FAMILIES {
        let blocks: Vec<_> = (0..BLOCKS).map(|_| generate(&mut rng, n)).collect();
        report(name, &blocks);
    }
}
