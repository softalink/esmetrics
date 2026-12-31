use esm_encoding::decimal::STALE_NAN;

use super::*;

type Samples<'a> = (&'a [i64], &'a [f64]);

#[test]
fn merge_sort_blocks() {
    let f = |blocks: &[Samples], dedup_interval: i64, (timestamps, values): Samples| {
        let mut series = Series::default();
        let mut starts = Vec::new();
        for (timestamps, values) in blocks.iter().filter(|b| !b.0.is_empty()) {
            starts.push(series.timestamps.len());
            series.timestamps.extend_from_slice(timestamps);
            series.values.extend_from_slice(values);
        }
        let are_ordered = starts.iter().skip(1).all(|&i| series.timestamps[i - 1] < series.timestamps[i]);
        let mut results = vec![are_ordered];
        if are_ordered {
            // The slow path must give the same result.
            results.push(false);
        }
        for are_ordered in results {
            let mut got =
                Series { timestamps: series.timestamps.clone(), values: series.values.clone(), ..Series::default() };
            super::merge_sort_blocks(&mut got, &starts, are_ordered, &mut MergeBuffers::default(), dedup_interval);
            assert_eq!(got.values, values, "unexpected values for {blocks:?}");
            assert_eq!(got.timestamps, timestamps, "unexpected timestamps for {blocks:?}");
        }
    };

    f(&[], 1, (&[], &[]));
    // Single block without samples
    f(&[(&[], &[])], 1, (&[], &[]));
    // Single block with a single samples.
    f(&[(&[1], &[4.2])], 1, (&[1], &[4.2]));
    // Single block with multiple samples.
    f(&[(&[1, 2, 3], &[4.2, 2.1, 10.0])], 1, (&[1, 2, 3], &[4.2, 2.1, 10.0]));
    // Single block with multiple samples with deduplication.
    f(&[(&[1, 2, 3], &[4.2, 2.1, 10.0])], 2, (&[2, 3], &[2.1, 10.0]));
    // Multiple blocks without time range intersection.
    f(&[(&[3, 5], &[5.2, 6.1]), (&[1, 2], &[4.2, 2.1])], 1, (&[1, 2, 3, 5], &[4.2, 2.1, 5.2, 6.1]));
    // Multiple blocks with time range intersection.
    f(&[(&[3, 5], &[5.2, 6.1]), (&[1, 2, 4], &[4.2, 2.1, 42.0])], 1, (&[1, 2, 3, 4, 5], &[4.2, 2.1, 5.2, 42.0, 6.1]));
    // Multiple blocks with time range inclusion.
    f(
        &[(&[0, 3, 5], &[9.0, 5.2, 6.1]), (&[1, 2, 4], &[4.2, 2.1, 42.0])],
        1,
        (&[0, 1, 2, 3, 4, 5], &[9.0, 4.2, 2.1, 5.2, 42.0, 6.1]),
    );
    // Multiple blocks with identical timestamps and identical values.
    f(
        &[(&[1, 2, 4, 5], &[9.0, 5.2, 6.1, 9.0]), (&[1, 2, 4], &[9.0, 5.2, 6.1])],
        1,
        (&[1, 2, 4, 5], &[9.0, 5.2, 6.1, 9.0]),
    );
    // Multiple blocks with identical timestamps.
    f(
        &[(&[1, 2, 4, 5], &[9.0, 5.2, 6.1, 9.0]), (&[1, 2, 4], &[4.2, 2.1, 42.0])],
        1,
        (&[1, 2, 4, 5], &[9.0, 5.2, 42.0, 9.0]),
    );
    // Multiple blocks with identical timestamps, disabled deduplication.
    f(
        &[(&[1, 2, 4], &[9.0, 5.2, 6.1]), (&[1, 2, 4], &[4.2, 2.1, 42.0])],
        0,
        (&[1, 1, 2, 2, 4, 4], &[9.0, 4.2, 2.1, 5.2, 6.1, 42.0]),
    );
    // Multiple blocks with identical timestamp ranges.
    f(
        &[
            (&[1, 2, 5, 10, 11], &[9.0, 8.0, 7.0, 6.0, 5.0]),
            (&[1, 2, 4, 10, 11, 12], &[21.0, 22.0, 23.0, 24.0, 25.0, 26.0]),
        ],
        1,
        (&[1, 2, 4, 5, 10, 11, 12], &[21.0, 22.0, 23.0, 7.0, 24.0, 25.0, 26.0]),
    );
    // Multiple blocks with identical timestamp ranges, no deduplication.
    f(
        &[
            (&[1, 2, 5, 10, 11], &[9.0, 8.0, 7.0, 6.0, 5.0]),
            (&[1, 2, 4, 10, 11, 12], &[21.0, 22.0, 23.0, 24.0, 25.0, 26.0]),
        ],
        0,
        (&[1, 1, 2, 2, 4, 5, 10, 10, 11, 11, 12], &[9.0, 21.0, 22.0, 8.0, 23.0, 7.0, 6.0, 24.0, 25.0, 5.0, 26.0]),
    );
    // Multiple blocks with identical timestamp ranges with deduplication.
    f(
        &[
            (&[1, 2, 5, 10, 11], &[9.0, 8.0, 7.0, 6.0, 5.0]),
            (&[1, 2, 4, 10, 11, 12], &[21.0, 22.0, 23.0, 24.0, 25.0, 26.0]),
        ],
        5,
        (&[5, 10, 12], &[7.0, 24.0, 26.0]),
    );
}

#[test]
fn equal_samples_prefix() {
    let f = |a: (&[i64], &[f64], usize), b: (&[i64], &[f64], usize), expected: usize| {
        let block = |(timestamps, values, next_idx)| SortBlock { timestamps, values, next_idx };
        assert_eq!(super::equal_samples_prefix(&block(a), &block(b)), expected, "a={a:?}, b={b:?}");
    };

    f((&[], &[], 0), (&[], &[], 0), 0);
    // Identical blocks
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 0), (&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 0), 4);
    // Non-zero NextIdx
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 2), (&[10, 20, 3, 4], &[50.0, 60.0, 7.0, 8.0], 2), 2);
    // Non-zero NextIdx with mismatch
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 1), (&[10, 2, 3, 4], &[50.0, 6.0, 7.0, 80.0], 1), 2);
    // Different lengths
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 0), (&[1, 2, 3], &[5.0, 6.0, 7.0], 0), 3);
    // Timestamps diverge
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 0), (&[1, 2, 30, 4], &[5.0, 6.0, 7.0, 8.0], 0), 2);
    // Values diverge
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 0), (&[1, 2, 3, 4], &[5.0, 60.0, 7.0, 8.0], 0), 1);
    // Zero matches
    f((&[1, 2, 3, 4], &[5.0, 6.0, 7.0, 8.0], 0), (&[5, 6, 7, 8], &[1.0, 2.0, 3.0, 4.0], 0), 0);
    // Compare staleness markers, matching
    f((&[1, 2, 3, 4], &[5.0, STALE_NAN, 7.0, 8.0], 0), (&[1, 2, 3, 4], &[5.0, STALE_NAN, 7.0, 8.0], 0), 4);
    // Special float values: +Inf, -Inf, 0, -0
    f(
        (&[1, 2, 3, 4], &[f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0], 0),
        (&[1, 2, 3, 4], &[f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0], 0),
        4,
    );
    // Positive zero vs negative zero (bitwise different)
    f((&[1, 2], &[5.0, 0.0], 0), (&[1, 2], &[5.0, -0.0], 0), 1);
}
