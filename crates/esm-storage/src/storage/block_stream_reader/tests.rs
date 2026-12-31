use std::time::Duration;

use super::*;
use crate::go_rand::Rand;
use crate::storage::block::MAX_ROWS_PER_BLOCK;
use crate::storage::inmemory_part::tests::{DEFAULT_PRECISION_BITS, metric_id};
use crate::storage::part_search::tests::run_concurrently;
use crate::storage::raw_row::RawRow;

pub(in crate::storage) fn new_test_block_stream_reader(rows: &[RawRow]) -> BlockStreamReader {
    BlockStreamReader::from_inmemory_part(Arc::new(InmemoryPart::from_rows(rows)))
}

fn row(id: u64, timestamp: i64, value: f64) -> RawRow {
    RawRow { tsid: metric_id(id), timestamp, value, precision_bits: DEFAULT_PRECISION_BITS }
}

/// Returns the number of blocks and rows.
fn read_all(bsr: &mut BlockStreamReader) -> Result<(usize, usize)> {
    let (mut blocks, mut rows) = (0, 0);
    while bsr.next_block()? {
        let b = bsr.block();
        b.unmarshal_data().context("cannot unmarshal block data")?;
        while b.next_row() {
            rows += 1;
        }
        blocks += 1;
    }
    Ok((blocks, rows))
}

#[track_caller]
fn check(rows: &[RawRow], expected_blocks_count: usize) {
    let mut bsr = new_test_block_stream_reader(rows);
    assert_eq!(read_all(&mut bsr).unwrap(), (expected_blocks_count, rows.len()));
}

#[test]
fn block_stream_reader_single_row() {
    check(&[row(0, 12334545, 1.2345)], 1);
}

#[test]
fn block_stream_reader_single_block_many_rows() {
    let mut rng = Rand::new(1);
    let rows: Vec<_> =
        (0..MAX_ROWS_PER_BLOCK as i64).map(|i| row(0, i * 1_000_000_000, rng.float64() * 1e9 - 5e8)).collect();
    check(&rows, 1);
}

#[test]
fn block_stream_reader_single_tsid_many_blocks() {
    let mut rng = Rand::new(1);
    let rows: Vec<_> = (0..5 * MAX_ROWS_PER_BLOCK)
        .map(|_| {
            let value = rng.norm_float64() * 1e4;
            RawRow { precision_bits: 1, ..row(0, (rng.norm_float64() * 1e9) as i64, value) }
        })
        .collect();
    check(&rows, 5);
}

#[test]
fn block_stream_reader_many_tsid_single_row() {
    let mut rng = Rand::new(1);
    let rows: Vec<_> = (0..1000).map(|i| row(i, i as i64 * 1_000_000_000, rng.float64() * 1e9 - 5e8)).collect();
    check(&rows, 1000);
}

const BLOCKS: u64 = 123;

fn many_tsid_many_rows() -> Vec<RawRow> {
    let mut rng = Rand::new(1);
    (0..3210)
        .map(|i| {
            let value = rng.float64();
            row((1_000_000_000 - i) % BLOCKS, (rng.float64() * 1e9) as i64, value)
        })
        .collect()
}

#[test]
fn block_stream_reader_many_tsid_many_rows() {
    check(&many_tsid_many_rows(), BLOCKS as usize);
}

#[test]
fn block_stream_reader_read_concurrent() {
    let rows = many_tsid_many_rows();
    let mp = Arc::new(InmemoryPart::from_rows(&rows));
    run_concurrently("read concurrent", Duration::from_secs(5), || {
        let (_, rows_count) = read_all(&mut BlockStreamReader::from_inmemory_part(Arc::clone(&mp)))?;
        ensure!(rows_count == rows.len(), "unexpected number of rows read; got {rows_count}; want {}", rows.len());
        Ok(())
    });
}

/// Blocks with equal marshaled timestamps share them even if the timestamps themselves are different.
#[test]
fn time_shifted_series_share_timestamps_data() {
    let rows: Vec<_> =
        (0..3).flat_map(|id| (0..100).map(move |i| row(id, id as i64 * 7 + i * 1000, i as f64))).collect();
    let mut bsr = new_test_block_stream_reader(&rows);
    for id in 0..3 {
        assert!(bsr.next_block().unwrap());
        let b = bsr.block();
        assert_eq!(b.header().timestamps_block_offset, 0);
        b.unmarshal_data().unwrap();
        assert_eq!(b.timestamps, (0..100).map(|i| id * 7 + i * 1000).collect::<Vec<_>>());
    }
    assert!(!bsr.next_block().unwrap());
}
