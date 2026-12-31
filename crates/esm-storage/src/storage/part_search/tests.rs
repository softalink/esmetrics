use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use esm_encoding::decimal;
use esm_testutil::with_go_timeout;

use super::*;
use crate::go_rand::Rand;
use crate::storage::block::{Block, MAX_ROWS_PER_BLOCK};
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::inmemory_part::tests::{DEFAULT_PRECISION_BITS, metric_id};
use crate::storage::part::Part;
use crate::storage::raw_block::RawBlock;
use crate::storage::raw_row::RawRow;

mod tables;

/// Name, metric ids to search, (min, max) timestamps, the expected (metric id, timestamps, values).
type Case = (&'static str, &'static [u64], (i64, i64), &'static [ExpectedBlock]);
type ExpectedBlock = (u64, &'static [i64], &'static [f64]);

fn check_table(cases: &[Case], rows: &[(u64, i64, f64)]) {
    let rows: Vec<_> = rows
        .iter()
        .map(|&(id, timestamp, value)| RawRow {
            tsid: metric_id(id),
            timestamp,
            value,
            precision_bits: DEFAULT_PRECISION_BITS,
        })
        .collect();
    let p = new_test_part(&rows);
    for &(name, ids, (min_timestamp, max_timestamp), expected) in cases {
        let tsids = Arc::new(ids.iter().copied().map(metric_id).collect());
        let expected: Vec<_> = expected
            .iter()
            .map(|&(id, timestamps, values)| RawBlock {
                tsid: metric_id(id),
                timestamps: timestamps.to_vec(),
                values: values.to_vec(),
            })
            .collect();
        check_part_search(name, &p, &tsids, TimeRange { min_timestamp, max_timestamp }, &expected);
    }
}

#[test]
fn part_search_one_row() {
    check_table(tables::ONE_ROW, &[(1234, 100, 345.0)]);
}

#[test]
fn part_search_two_rows_one_tsid() {
    check_table(tables::TWO_ROWS_ONE_TSID, &[(1234, 100, 345.0), (1234, 200, 456.0)]);
}

#[test]
fn part_search_two_rows_two_tsid() {
    check_table(tables::TWO_ROWS_TWO_TSID, &[(1234, 100, 345.0), (2345, 200, 456.0)]);
}

#[test]
fn part_search_multi_rows_one_tsid() {
    for rows_count in [1, 10, 100, 1000, 10_000, 100_000] {
        let mut rng = Rand::new(1);
        let rows: Vec<_> = (0..rows_count)
            .map(|_| RawRow {
                tsid: metric_id(1111),
                timestamp: (rng.norm_float64() * 1e6) as i64,
                value: (rng.norm_float64() * 1e5).trunc(),
                precision_bits: 24,
            })
            .collect();
        let tsids = Arc::new(vec![metric_id(1111)]);
        let tr = TimeRange { min_timestamp: -100_000, max_timestamp: 100_000 };
        let expected = get_test_expected_raw_blocks(&rows, &tsids, tr);
        check_part_search(&format!("rows={rows_count}"), &new_test_part(&rows), &tsids, tr, &expected);
    }
}

#[test]
fn part_search_multi_rows_multi_tsids() {
    for rows_count in [1, 10, 100, 1000, 10_000, 100_000] {
        let mut tsids_count = 1;
        while tsids_count <= rows_count {
            check_multi_rows_multi_tsids(rows_count, tsids_count);
            tsids_count *= 10;
        }
    }
}

fn check_multi_rows_multi_tsids(rows_count: usize, tsids_count: usize) {
    let mut rng = Rand::new(2);
    let rows: Vec<_> = (0..rows_count)
        .map(|_| RawRow {
            tsid: metric_id(rng.intn(tsids_count) as u64),
            timestamp: (rng.norm_float64() * 1e6) as i64,
            value: (rng.norm_float64() * 1e5).trunc(),
            precision_bits: 24,
        })
        .collect();
    let mut tsids: Vec<_> = (0..100).map(|_| metric_id(rng.intn(tsids_count * 3) as u64)).collect();
    tsids.sort_unstable();
    let tsids = Arc::new(tsids);
    let tr = TimeRange { min_timestamp: -100_000, max_timestamp: 100_000 };
    let expected = get_test_expected_raw_blocks(&rows, &tsids, tr);
    let name = format!("rows={rows_count}, tsids={tsids_count}");
    check_part_search(&name, &new_test_part(&rows), &tsids, tr, &expected);
}

fn check_part_search(name: &str, p: &PartRef, tsids: &Arc<Vec<Tsid>>, tr: TimeRange, expected: &[RawBlock]) {
    check_serial(p, tsids, tr, expected).unwrap_or_else(|e| panic!("{name}: error in serial part search: {e:#}"));
    run_concurrently(&format!("{name}: concurrent part search"), Duration::from_secs(1), || {
        check_serial(p, tsids, tr, expected)
    });
}

/// Runs `f` in 5 threads and checks the results. As in Go, the time limit starts again for every result.
pub(in crate::storage) fn run_concurrently(name: &str, go_timeout: Duration, f: impl Fn() -> Result<()> + Sync) {
    const THREADS: usize = 5;
    let (tx, rx) = channel();
    std::thread::scope(|s| {
        for _ in 0..THREADS {
            let (tx, f) = (tx.clone(), &f);
            s.spawn(move || tx.send(f()).unwrap());
        }
        // Then a panic of a thread ends the wait for its result.
        drop(tx);
        for _ in 0..THREADS {
            let result = with_go_timeout(go_timeout, || rx.recv()).expect("a thread has panicked");
            result.unwrap_or_else(|e| panic!("{name}: {e:#}"));
        }
    });
}

fn check_serial(p: &PartRef, tsids: &Arc<Vec<Tsid>>, tr: TimeRange, expected: &[RawBlock]) -> Result<()> {
    let mut ps = PartSearch::new(Arc::clone(p), Arc::clone(tsids), tr);
    let mut bs = Vec::new();
    while ps.next_block()? {
        let mut b = Block::default();
        ps.block_ref.must_read_block(&mut b);
        bs.push(b);
    }
    check_equal_raw_blocks(&new_test_raw_blocks(bs, tr), expected)
}

pub(in crate::storage) fn check_equal_raw_blocks(a: &[RawBlock], b: &[RawBlock]) -> Result<()> {
    let (a, b) = (merge_raw_blocks(a), merge_raw_blocks(b));
    anyhow::ensure!(a.len() == b.len(), "blocks length mismatch: got {}; want {}", a.len(), b.len());
    for (i, (got, want)) in a.iter().zip(&b).enumerate() {
        anyhow::ensure!(got == want, "blocks mismatch on position {i}; got\n{got:?}; want\n{want:?}");
    }
    Ok(())
}

pub(in crate::storage) fn new_test_raw_blocks(bs: Vec<Block>, tr: TimeRange) -> Vec<RawBlock> {
    bs.into_iter().map(|b| new_test_raw_block(b, tr)).filter(|rb| !rb.values.is_empty()).collect()
}

fn new_test_raw_block(mut b: Block, tr: TimeRange) -> RawBlock {
    b.unmarshal_data().unwrap();
    let mut rb = RawBlock { tsid: b.bh.tsid, ..RawBlock::default() };
    let mut values = Vec::new();
    while b.next_row() {
        let timestamp = b.timestamps[b.next_idx - 1];
        if timestamp < tr.min_timestamp {
            continue;
        }
        if timestamp > tr.max_timestamp {
            break;
        }
        rb.timestamps.push(timestamp);
        values.push(b.values[b.next_idx - 1]);
    }
    decimal::append_decimal_to_float(&mut rb.values, &values, b.bh.scale);

    // The filter used by queries must return the same rows.
    let (mut timestamps, mut values) = (Vec::new(), Vec::new());
    b.append_rows_with_time_range_filter(&mut timestamps, &mut values, tr);
    assert_eq!((&timestamps, &values), (&rb.timestamps, &rb.values));
    rb
}

/// Combines blocks for the same series and sorts their rows.
fn merge_raw_blocks(src: &[RawBlock]) -> Vec<RawBlock> {
    src.chunk_by(|a, b| a.tsid.metric_id == b.tsid.metric_id)
        .map(|rbs| {
            let mut rows: Vec<(i64, f64)> =
                rbs.iter().flat_map(|rb| rb.timestamps.iter().copied().zip(rb.values.iter().copied())).collect();
            rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let (timestamps, values) = rows.into_iter().unzip();
            RawBlock { tsid: rbs[0].tsid, timestamps, values }
        })
        .collect()
}

pub(in crate::storage) fn get_test_expected_raw_blocks(
    rows: &[RawRow],
    tsids: &[Tsid],
    tr: TimeRange,
) -> Vec<RawBlock> {
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| (a.tsid, a.timestamp, a.value).partial_cmp(&(b.tsid, b.timestamp, b.value)).unwrap());
    let mut expected = Vec::new();
    for rows in rows.chunk_by(|a, b| a.tsid.metric_id == b.tsid.metric_id) {
        if !tsids.contains(&rows[0].tsid) {
            continue;
        }
        for rows in rows.chunks(MAX_ROWS_PER_BLOCK) {
            let (timestamps, values): (Vec<_>, Vec<_>) =
                rows.iter().filter(|r| tr.contains(r.timestamp)).map(|r| (r.timestamp, r.value)).unzip();
            if !timestamps.is_empty() {
                expected.push(RawBlock { tsid: rows[0].tsid, timestamps, values });
            }
        }
    }
    expected
}

fn new_test_part(rows: &[RawRow]) -> PartRef {
    Arc::new(Part::from_inmemory_part(Arc::new(InmemoryPart::from_rows(rows))))
}

/// The number of series in the part returned by [`corrupted_part`].
pub(in crate::storage) const CORRUPTED_PART_SERIES: u64 = 4000;

/// Returns a part with multiple index blocks. The second one is corrupted.
pub(in crate::storage) fn corrupted_part(dir: &std::path::Path) -> PartRef {
    use std::io::{Seek, SeekFrom, Write};

    let rows: Vec<_> = (0..CORRUPTED_PART_SERIES)
        .map(|id| RawRow { tsid: metric_id(id), timestamp: 1000, value: 1.0, precision_bits: 64 })
        .collect();
    let path = dir.join("part");
    InmemoryPart::from_rows(&rows).must_store_to_disk(&path);
    let p = Part::must_open(&path);
    assert!(p.metaindex.len() > 2, "too few index blocks: {}", p.metaindex.len());
    let mr = &p.metaindex[1];
    let mut index = std::fs::OpenOptions::new().write(true).open(path.join("index.bin")).unwrap();
    index.seek(SeekFrom::Start(mr.index_block_offset)).unwrap();
    index.write_all(&vec![0; mr.index_block_size as usize]).unwrap();
    Arc::new(p)
}

#[test]
fn errors_are_permanent() {
    let dir = tempfile::tempdir().unwrap();
    let p = corrupted_part(dir.path());
    let tsids = Arc::new((0..CORRUPTED_PART_SERIES).map(metric_id).collect());
    let mut ps = PartSearch::new(p, tsids, TimeRange { min_timestamp: 0, max_timestamp: 2000 });
    let mut blocks = 0;
    let err = loop {
        match ps.next_block() {
            Ok(true) => blocks += 1,
            Ok(false) => panic!("missing error"),
            Err(e) => break format!("{e:#}"),
        }
    };
    assert!(blocks > 0 && blocks < CORRUPTED_PART_SERIES, "unexpected number of blocks before the error: {blocks}");
    assert!(err.contains("cannot read index block for part"), "{err}");
    for _ in 0..3 {
        assert_eq!(format!("{:#}", ps.next_block().unwrap_err()), err);
    }
}
