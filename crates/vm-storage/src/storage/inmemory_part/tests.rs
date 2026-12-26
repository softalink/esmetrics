use std::sync::Arc;

use super::*;
use crate::go_rand::Rand;
use crate::storage::block_stream_reader::BlockStreamReader;
use crate::storage::tsid::Tsid;
use crate::storage::tsid::tests::random_tsid;

pub(in crate::storage) const DEFAULT_PRECISION_BITS: u8 = 4;

pub(in crate::storage) fn metric_id(metric_id: u64) -> Tsid {
    Tsid { metric_id, ..Tsid::default() }
}

#[test]
fn inmemory_part_init_from_rows() {
    check(
        &[RawRow { tsid: metric_id(234), timestamp: 123, value: 456.789, precision_bits: DEFAULT_PRECISION_BITS }],
        1,
    );

    let mut rng = Rand::new(1);
    let mut tsid_rng = Rand::new(1);

    // Test a single tsid.
    let tsid = random_tsid(&mut tsid_rng);
    let rows: Vec<_> = (0..10_000)
        .map(|_| RawRow {
            tsid,
            timestamp: (rng.norm_float64() * 1e7) as i64,
            value: rng.norm_float64() * 100.0,
            precision_bits: DEFAULT_PRECISION_BITS,
        })
        .collect();
    check(&rows, 2);

    // Test distinct tsids.
    let rows: Vec<_> = (0..10_000)
        .map(|i| RawRow {
            tsid: Tsid { metric_id: i, ..random_tsid(&mut tsid_rng) },
            timestamp: (rng.norm_float64() * 1e7) as i64,
            value: rng.norm_float64() * 100.0,
            precision_bits: (i % 64) as u8 + 1,
        })
        .collect();
    check(&rows, 10_000);
}

fn check(rows: &[RawRow], blocks_count: usize) {
    let min_timestamp = rows.iter().map(|r| r.timestamp).min().unwrap();
    let max_timestamp = rows.iter().map(|r| r.timestamp).max().unwrap();

    let mp = Arc::new(InmemoryPart::from_rows(rows));
    assert_eq!(mp.ph.rows_count as usize, rows.len());
    assert_eq!((mp.ph.min_timestamp, mp.ph.max_timestamp), (min_timestamp, max_timestamp));

    let mut bsr = BlockStreamReader::from_inmemory_part(mp);
    let (mut rows_read, mut blocks_read) = (0, 0);
    let mut prev_tsid = Tsid::default();
    while bsr.next_block().unwrap() {
        let b = bsr.block();
        let bh = *b.header();
        assert!(bh.tsid >= prev_tsid, "TSIDs must be sorted");
        prev_tsid = bh.tsid;
        assert!(bh.min_timestamp >= min_timestamp && bh.max_timestamp <= max_timestamp, "{bh:?}");

        b.unmarshal_data().unwrap();
        let mut prev_timestamp = bh.min_timestamp;
        let mut block_rows = 0;
        while b.next_row() {
            let timestamp = b.timestamps[b.next_idx - 1];
            assert!(timestamp >= bh.min_timestamp && timestamp <= bh.max_timestamp, "{timestamp} is outside {bh:?}");
            assert!(timestamp >= prev_timestamp, "timestamps must be sorted");
            prev_timestamp = timestamp;
            block_rows += 1;
        }
        assert_eq!(block_rows, bh.rows_count);
        rows_read += block_rows as usize;
        blocks_read += 1;
    }
    assert_eq!((blocks_read, rows_read), (blocks_count, rows.len()));
}
