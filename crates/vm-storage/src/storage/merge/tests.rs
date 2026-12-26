use std::sync::Arc;

use super::*;
use crate::go_rand::Rand;
use crate::storage::block_stream_reader::tests::new_test_block_stream_reader;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::inmemory_part::tests::{DEFAULT_PRECISION_BITS, metric_id};
use crate::storage::raw_row::RawRow;
use crate::storage::tsid::Tsid;
use crate::storage::tsid::tests::random_tsid;

fn row(timestamp: i64, value: f64) -> RawRow {
    RawRow { timestamp, value, precision_bits: DEFAULT_PRECISION_BITS, ..RawRow::default() }
}

/// Returns a row with random timestamp and value.
fn random_row(rng: &mut Rand, tsid: Tsid, precision_bits: u8, scale: f64) -> RawRow {
    let timestamp = rng.intn(1_000_000_000) as i64;
    RawRow { tsid, timestamp, value: rng.norm_float64() * scale, precision_bits }
}

/// Merges parts created from `rowss` and checks the result.
#[track_caller]
fn check(rowss: &[Vec<RawRow>], expected_blocks_count: usize) {
    let bsrs = rowss.iter().map(|rows| new_test_block_stream_reader(rows)).collect::<Vec<_>>();
    let expected_rows_count = rowss.iter().map(Vec::len).sum::<usize>();
    let timestamps = || rowss.iter().flatten().map(|r| r.timestamp);
    let (min_timestamp, max_timestamp) = (timestamps().min().unwrap(), timestamps().max().unwrap());

    let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
    let mp = merge(bsrs, None, 0, &rows_merged, &rows_deleted).unwrap();

    // Verify written data.
    assert_eq!(mp.ph.rows_count as usize, expected_rows_count, "rows count in partHeader");
    assert_eq!(rows_merged.into_inner() as usize, expected_rows_count, "rowsMerged");
    assert_eq!(rows_deleted.into_inner(), 0, "rowsDeleted");
    assert_eq!((mp.ph.min_timestamp, mp.ph.max_timestamp), (min_timestamp, max_timestamp));

    let mut bsr = BlockStreamReader::from_inmemory_part(Arc::new(mp));
    let (mut blocks_count, mut rows_count) = (0, 0);
    let mut prev_tsid = Tsid::default();
    while bsr.next_block().unwrap() {
        let b = bsr.block();
        let bh = *b.header();
        assert!(bh.tsid >= prev_tsid, "the next block cannot have smaller TSID than the previous block");
        prev_tsid = bh.tsid;
        assert!(bh.rows_count > 0, "got zero rows in a block");
        assert!(bh.min_timestamp >= min_timestamp && bh.max_timestamp <= max_timestamp, "{bh:?}");

        b.unmarshal_data().unwrap();
        let mut prev_timestamp = bh.min_timestamp;
        let mut rows_per_block = 0;
        while b.next_row() {
            rows_per_block += 1;
            let timestamp = b.timestamps[b.next_idx - 1];
            assert!(timestamp >= prev_timestamp, "timestamps must be sorted");
            prev_timestamp = timestamp;
        }
        assert!(prev_timestamp <= bh.max_timestamp, "the last timestamp cannot be bigger than MaxTimestamp");
        assert_eq!(rows_per_block, bh.rows_count);
        rows_count += rows_per_block as usize;
        blocks_count += 1;
    }
    assert_eq!((blocks_count, rows_count), (expected_blocks_count, expected_rows_count));
}

fn merge(
    mut bsrs: Vec<BlockStreamReader>,
    stop: Option<&AtomicBool>,
    retention_deadline: i64,
    rows_merged: &AtomicU64,
    rows_deleted: &AtomicU64,
) -> Result<InmemoryPart> {
    let mut mp = InmemoryPart::default();
    let bsw = BlockStreamWriter::from_inmemory_part(&mut mp, -5);
    let dmis = uint64set::Set::default();
    mp.ph = merge_block_streams(bsw, &mut bsrs, stop, &dmis, retention_deadline, rows_merged, rows_deleted)?;
    Ok(mp)
}

#[test]
fn merge_block_streams_one_stream_one_row() {
    check(&[vec![row(82394327423432, 123.42389)]], 1);
}

#[test]
fn merge_block_streams_one_stream_one_block_many_rows() {
    let mut rng = Rand::new(1);
    let rows = (0..MAX_ROWS_PER_BLOCK).map(|_| random_row(&mut rng, Tsid::default(), 4, 2332.0)).collect();
    check(&[rows], 1);
}

#[test]
fn merge_block_streams_one_stream_many_blocks_one_row() {
    const BLOCKS_COUNT: usize = 1234;
    let mut rng = Rand::new(1);
    let mut tsid_rng = Rand::new(1);
    let rows = (0..BLOCKS_COUNT as u64)
        .map(|i| {
            let tsid = Tsid { metric_id: i * 123, ..random_tsid(&mut tsid_rng) };
            random_row(&mut rng, tsid, 4, 2332.0)
        })
        .collect();
    check(&[rows], BLOCKS_COUNT);
}

/// Returns rows for `blocks_count` series. The first row belongs to the series `offset`.
fn many_blocks(rng: &mut Rand, tsid: Tsid, rows: u64, offset: u64, blocks_count: u64, bits: u8) -> Vec<RawRow> {
    (0..rows).map(|i| random_row(rng, Tsid { metric_id: (i + offset) % blocks_count, ..tsid }, bits, 2332.0)).collect()
}

#[test]
fn merge_block_streams_one_stream_many_blocks_many_rows() {
    let tsid = random_tsid(&mut Rand::new(1));
    check(&[many_blocks(&mut Rand::new(1), tsid, 4938, 0, 1234, 4)], 1234);
}

#[test]
fn merge_block_streams_two_streams_one_block_two_rows() {
    // Identical rows
    let rows = vec![row(182394327423432, 3123.42389)];
    check(&[rows.clone(), rows], 1);

    // Distinct rows for the same TSID.
    check(&[vec![row(23849834543, 3123.42389)], vec![row(12332443, 23.42389)]], 1);
}

#[test]
fn merge_block_streams_two_streams_two_blocks_one_row() {
    let row1 = RawRow { tsid: metric_id(8454), ..row(4389345, 33.42389) };
    let row2 = RawRow { tsid: metric_id(4454), ..row(8394584354, 323.42389) };
    check(&[vec![row1], vec![row2]], 2);
}

#[test]
fn merge_block_streams_two_streams_many_blocks_many_rows() {
    const BLOCKS_COUNT: u64 = 1234;
    let tsid = random_tsid(&mut Rand::new(1));
    let mut rng = Rand::new(1);
    let rows1 = many_blocks(&mut rng, tsid, 4938, 0, BLOCKS_COUNT, 2);
    let rows2 = many_blocks(&mut rng, tsid, 3281, 17, BLOCKS_COUNT, 2);
    check(&[rows1, rows2], BLOCKS_COUNT as usize);
}

/// Returns rows with the timestamps `start + i*step`.
fn sequential_rows(rng: &mut Rand, count: usize, start: i64, step: i64) -> Vec<RawRow> {
    (0..count as i64)
        .map(|i| RawRow { precision_bits: 5, ..row(start + i * step, (rng.norm_float64() * 1e2).trunc()) })
        .collect()
}

#[test]
fn merge_block_streams_two_streams_big_overlapping_blocks() {
    let mut rng = Rand::new(1);
    let rows1 = sequential_rows(&mut rng, MAX_ROWS_PER_BLOCK + 234, 0, 2894);
    let rows2 = sequential_rows(&mut rng, MAX_ROWS_PER_BLOCK + 2344, 0, 2494);
    check(&[rows1, rows2], 3);
}

#[test]
fn merge_block_streams_two_streams_big_sequential_blocks() {
    let mut rng = Rand::new(1);
    let rows1 = sequential_rows(&mut rng, MAX_ROWS_PER_BLOCK + 234, 0, 2894);
    let max_timestamp1 = rows1[rows1.len() - 1].timestamp;
    let rows2 = sequential_rows(&mut rng, MAX_ROWS_PER_BLOCK - 233, max_timestamp1, 2494);
    check(&[rows1, rows2], 3);
}

fn many_streams(max_rows_per_stream: usize) -> Vec<Vec<RawRow>> {
    let tsid = random_tsid(&mut Rand::new(1));
    let mut rng = Rand::new(1);
    (0..20)
        .map(|_| {
            let rows_per_stream = rng.intn(max_rows_per_stream) as u64;
            (0..rows_per_stream)
                .map(|j| random_row(&mut rng, Tsid { metric_id: j % 113, ..tsid }, DEFAULT_PRECISION_BITS, 1.0))
                .collect()
        })
        .collect()
}

#[test]
fn merge_block_streams_many_streams_many_blocks_many_rows() {
    check(&many_streams(500), 113);
}

#[test]
fn merge_forcibly_stop() {
    let bsrs = many_streams(1000).iter().map(|rows| new_test_block_stream_reader(rows)).collect();
    let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
    let stop = AtomicBool::new(true); // forcibly stop the merge
    let err = merge(bsrs, Some(&stop), 0, &rows_merged, &rows_deleted).err().expect("the merge must be stopped");
    assert!(is_forcibly_stopped(&err), "unexpected error: {err:#}");
    assert_eq!((rows_merged.into_inner(), rows_deleted.into_inner()), (0, 0));
}

/// Reads all the rows as (metric id, timestamp, decimal value, scale).
fn read_rows(mp: InmemoryPart) -> Vec<(u64, i64, f64)> {
    let mut bsr = BlockStreamReader::from_inmemory_part(Arc::new(mp));
    let mut rows = Vec::new();
    while bsr.next_block().unwrap() {
        let b = bsr.block();
        b.unmarshal_data().unwrap();
        let mut values = Vec::new();
        decimal::append_decimal_to_float(&mut values, &b.values, b.bh.scale);
        rows.extend(b.timestamps.iter().zip(values).map(|(&ts, v)| (b.bh.tsid.metric_id, ts, v)));
    }
    rows
}

/// In-place appending, merging of overlapped blocks, different scales and dropping of old samples
/// must give the same rows as sorting does.
#[test]
fn merged_rows_equal_to_sorted_rows() {
    let mut rng = Rand::new(5);
    for (is_sequential, retention_deadline) in [(true, 0), (true, 2_500), (false, 0), (false, 2_500)] {
        let mut rowss = vec![Vec::new(); 7];
        // Unique timestamps make the order of rows deterministic.
        for i in 0..60_000 {
            let stream = if is_sequential { i / 9_000 } else { rng.intn(7) };
            let value = rng.intn(100_000) as f64 / 10f64.powi((stream % 3) as i32);
            rowss[stream].push(RawRow {
                precision_bits: 64,
                tsid: metric_id(rng.intn(5) as u64 / 2),
                ..row(i as i64, value)
            });
        }
        let mut want: Vec<_> = rowss
            .iter()
            .flatten()
            .filter(|r| r.timestamp >= retention_deadline)
            .map(|r| (r.tsid.metric_id, r.timestamp, r.value))
            .collect();
        want.sort_by_key(|r| (r.0, r.1));

        let bsrs = rowss.iter().map(|rows| new_test_block_stream_reader(rows)).collect();
        let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
        let mp = merge(bsrs, None, retention_deadline, &rows_merged, &rows_deleted).unwrap();
        assert_eq!(rows_merged.into_inner(), mp.ph.rows_count);
        assert_eq!(rows_deleted.into_inner() + mp.ph.rows_count, 60_000);
        let mut got: Vec<_> = read_rows(mp).into_iter().filter(|r| r.1 >= retention_deadline).collect();
        if !is_sequential {
            // Like in Go, the resulting blocks may overlap if more than two source blocks overlap.
            got.sort_by_key(|r| (r.0, r.1));
        }
        assert!(got == want, "unexpected rows; is_sequential={is_sequential}, deadline={retention_deadline}");
    }
}
