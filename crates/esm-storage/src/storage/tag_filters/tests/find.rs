use std::hint::black_box;
use std::time::{Duration, Instant};

use super::super::find::find;
use super::TagFilter;

fn naive_find(b: &[u8], needle: &[u8]) -> Option<usize> {
    b.windows(needle.len()).position(|w| w == needle)
}

/// Returns the lowest duration of 200 calls to `f` among many runs, so other running threads do not affect it.
fn best_duration(mut f: impl FnMut()) -> Duration {
    let run = |_| {
        let start = Instant::now();
        (0..200).for_each(|_| f());
        start.elapsed()
    };
    (0..200).map(run).min().unwrap()
}

/// `.*literal.*` is verified against every label value during index scans, so it must not compare
/// the literal at every position of the value.
#[cfg(target_arch = "x86_64")]
#[test]
#[cfg_attr(debug_assertions, ignore = "the speed matters in optimized builds only")]
fn substring_match_is_faster_than_naive_search() {
    let value = b"instance-00123.eu-west-1.compute.internal.example.com:9100\x01";
    for expr in [".*foo.*", ".+foo.*", ".*foo.*bar.*[0-9]"] {
        let tf = TagFilter::new(b"prefix", b"key", expr.as_bytes(), false, true).unwrap();
        let naive = best_duration(|| {
            black_box(naive_find(black_box(value), black_box(b"foo")));
        });
        let actual = best_duration(|| assert!(!tf.match_suffix(black_box(value)).unwrap()));
        assert!(actual * 2 < naive, "{expr}: got {actual:?} per 200 calls; naive search takes {naive:?}");
    }
}

#[test]
fn find_matches_naive_search() {
    assert_eq!(find(b"", b""), Some(0));
    assert_eq!(find(b"foo", b""), Some(0));
    assert_eq!(find(b"", b"a"), None);

    // Values over a small alphabet have many partial matches.
    let mut state = 1u32;
    let mut next_byte = || {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        [b'a', b'b', 0xff][(state >> 16) as usize % 3]
    };
    for len in 1..=70 {
        for _ in 0..5 {
            let b: Vec<u8> = (0..len).map(|_| next_byte()).collect();
            for needle_len in 1..=len + 1 {
                let random: Vec<u8> = (0..needle_len).map(|_| next_byte()).collect();
                assert_eq!(find(&b, &random), naive_find(&b, &random), "b={b:?}, needle={random:?}");
                for needle in b.windows(needle_len) {
                    assert_eq!(find(&b, needle), naive_find(&b, needle), "b={b:?}, needle={needle:?}");
                }
            }
        }
    }
    // The only match is at the given position.
    for len in 3..=70 {
        for i in 0..=len - 3 {
            let mut b = vec![b'x'; len];
            b[i..i + 3].copy_from_slice(b"foo");
            assert_eq!(find(&b, b"foo"), Some(i), "len={len}");
        }
    }
}
