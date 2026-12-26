use std::time::{Duration, Instant};

use super::Set;

fn set_of(items: impl IntoIterator<Item = u64>) -> Set {
    let mut s = Set::new();
    items.into_iter().for_each(|x| s.add(x));
    s
}

/// The best time of subtracting a single item from a set of `n` items.
fn subtract_one_time(n: u64) -> Duration {
    let mut s = set_of(0..n);
    let one = set_of([5]);
    (0..20)
        .map(|_| {
            s.add(5);
            let start = Instant::now();
            for _ in 0..50 {
                s.subtract(&one);
            }
            let d = start.elapsed();
            assert_eq!(s.len() as u64, n - 1);
            d
        })
        .min()
        .unwrap()
}

/// As in Go, the cost depends on the smaller operand, not on the size of the set.
#[test]
fn subtract_cost_does_not_grow_with_the_set() {
    let small = subtract_one_time(1 << 16);
    let big = subtract_one_time(1 << 23);
    assert!(big < small * 16 + Duration::from_micros(200), "small set: {small:?}, 128x bigger set: {big:?}");
}

/// Every combination of small pools and bitmaps keeps the length exact.
#[test]
fn subtract_counts_removed_items() {
    let shapes: [Vec<u64>; 5] = [
        (0..10).collect(),
        (5..40).map(|x| x * 3).collect(),
        (0..5000).collect(),
        (0..200_000).step_by(7).collect(),
        (1 << 32..(1 << 32) + 100).chain(3..9).collect(),
    ];
    for a in &shapes {
        for b in &shapes {
            let mut s = set_of(a.iter().copied());
            s.subtract(&set_of(b.iter().copied()));
            let want: Vec<u64> = {
                let mut v: Vec<u64> = a.iter().copied().filter(|x| !b.contains(x)).collect();
                v.sort_unstable();
                v
            };
            let mut got = Vec::new();
            s.append_to(&mut got);
            assert_eq!(got, want);
            assert_eq!(s.len(), want.len());
        }
    }
}
