use std::time::{Duration, Instant};

use anyhow::ensure;
use esm_runtime::clock;

use super::*;
use crate::go_rand::Rand;
use crate::storage::block::Block;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::inmemory_part::tests::metric_id;
use crate::storage::part::Part;
use crate::storage::part_search::tests::{
    CORRUPTED_PART_SERIES, check_equal_raw_blocks, corrupted_part, get_test_expected_raw_blocks, new_test_raw_blocks,
    run_concurrently,
};
use crate::storage::partition::PartitionMetrics;
use crate::storage::partition::tests::{TestPartition, create_test_partition, new_test_env, reopen_test_partition};
use crate::storage::raw_block::RawBlock;
use crate::storage::raw_row::RawRow;

#[test]
fn partition_search() {
    let ptt = clock::now_millis();
    let TimeRange { min_timestamp: min, max_timestamp: max } = TimeRange::from_partition_timestamp(ptt);
    let f = |name: &str, min_timestamp, max_timestamp, parts_count, max_rows_per_part, tsids_count| {
        let start = Instant::now();
        let tr = TimeRange { min_timestamp, max_timestamp };
        check_partition_search(name, ptt, tr, parts_count, max_rows_per_part, tsids_count);
        println!("{name}: {:?}", start.elapsed());
    };
    f("SinglePart", min + 4000, max - 4000, 1, 10000, 10);
    f("SingleRowPerPart", min + 4000, max - 4000, 1000, 1, 10);
    f("SingleTSID", min + 4000, max - 4000, 5, 10000, 1);
    f("ManyParts", min + 4000, max - 4000, 300, 300, 20);
    f("ManyTSIDs", min + 4000, max - 4000, 5, 10000, 1000);
    f("ExactTimeRange", min, max, 5, 1000, 10);
    f("InnerTimeRange", min + 4000, max - 4000, 5, 1000, 10);
    f("OuterTimeRange", min - 1_000_000, max + 1_000_000, 5, 1000, 10);
    f("LowTimeRange", min - 2_000_000, min - 1_000_000, 5, 1000, 10);
    f("HighTimeRange", max + 1_000_000, max + 2_000_000, 5, 1000, 10);
    f("LowerEndTimeRange", min - 1_000_000, max - 4000, 5, 1000, 10);
    f("HigherEndTimeRange", min + 4000, max + 1_000_000, 5, 1000, 10);
}

fn check_partition_search(
    name: &str,
    ptt: i64,
    tr: TimeRange,
    parts_count: usize,
    max_rows_per_part: usize,
    tsids_count: usize,
) {
    let mut rng = Rand::new(1);

    // Generate tsids to search.
    let mut tsids: Vec<_> = (0..25).map(|_| metric_id(rng.intn(tsids_count * 2) as u64)).collect();
    tsids.sort_unstable();
    let tsids = Arc::new(tsids);

    // Generate the expected blocks.
    let mut expected = Vec::new();
    let ptr = TimeRange::from_partition_timestamp(ptt);
    let mut rowss = Vec::new();
    for _ in 0..parts_count {
        let mut rows = Vec::new();
        let mut timestamp = ptr.min_timestamp;
        let rows_count = 1 + rng.intn(max_rows_per_part);
        for _ in 0..rows_count {
            let r = RawRow {
                tsid: metric_id(rng.intn(tsids_count) as u64),
                timestamp,
                value: (rng.norm_float64() * 1e5).trunc(),
                precision_bits: 30,
            };
            timestamp += rng.intn(10_000) as i64;
            if timestamp > ptr.max_timestamp {
                break;
            }
            rows.push(r);
        }
        expected.extend(get_test_expected_raw_blocks(&rows, &tsids, tr));
        rowss.push(rows);
    }
    expected.sort_by_key(|rb| (rb.tsid, rb.timestamps[0]));
    let rows_count: usize = rowss.iter().map(Vec::len).sum();

    // Create partition from rowss and test search on it.
    let dir = tempfile::tempdir().unwrap();
    let env = new_test_env(clock::now_millis() - ptr.min_timestamp + 3600 * 1000);
    let pt = create_test_partition(&dir, ptt, env);
    for rows in &rowss {
        pt.add_rows(rows);
        // Flush just added rows to a separate part.
        pt.debug_flush();
    }
    check(name, &pt, &tsids, tr, &expected, None);
    pt.must_close();

    // Open the created partition and test search on it.
    let pt = reopen_test_partition(&pt);
    check(name, &pt, &tsids, tr, &expected, Some(rows_count as u64));
    pt.must_close();
}

fn check(
    name: &str,
    pt: &TestPartition,
    tsids: &Arc<Vec<Tsid>>,
    tr: TimeRange,
    expected: &[RawBlock],
    rows_count: Option<u64>,
) {
    let f = || check_serial(pt, tsids, tr, expected, rows_count);
    f().unwrap_or_else(|e| panic!("{name}: error in serial partition search: {e:#}"));
    run_concurrently(name, Duration::from_secs(1), f);
}

fn check_serial(
    pt: &TestPartition,
    tsids: &Arc<Vec<Tsid>>,
    tr: TimeRange,
    expected: &[RawBlock],
    rows_count: Option<u64>,
) -> Result<()> {
    // Verify rows count only on partition opened from files. Online created partition may contain
    // incomplete number of rows due to the race with raw rows flusher.
    let check_rows_count = || {
        let mut m = PartitionMetrics::default();
        pt.update_metrics(&mut m);
        let got = m.total_rows_count();
        ensure!(rows_count.is_none_or(|want| got == want), "unexpected rows count; got {got}; want {rows_count:?}");
        Ok(())
    };
    check_rows_count()?;

    let mut bs = Vec::new();
    let mut pts = PartitionSearch::new(pt, tsids, tr)?;
    while pts.next_block()? {
        let mut b = Block::default();
        pts.block_ref().unwrap().must_read_block(&mut b);
        bs.push(b);
    }
    drop(pts);
    check_equal_raw_blocks(&new_test_raw_blocks(bs, tr), expected).context("unequal blocks")?;
    check_rows_count()?;

    // verify that empty tsids returns empty result
    let mut pts = PartitionSearch::new(pt, &Arc::default(), tr)?;
    ensure!(!pts.next_block()?, "unexpected block got for an empty tsids list");
    Ok(())
}

#[test]
fn errors_are_permanent() {
    let dir = tempfile::tempdir().unwrap();
    let tsids = Arc::new((0..CORRUPTED_PART_SERIES).map(metric_id).collect::<Vec<_>>());
    let tr = TimeRange { min_timestamp: 0, max_timestamp: 2000 };
    let row = RawRow { tsid: metric_id(1), timestamp: 1500, value: 1.0, precision_bits: 64 };
    let good_part = Arc::new(Part::from_inmemory_part(Arc::new(InmemoryPart::from_rows(&[
        row,
        RawRow { tsid: metric_id(CORRUPTED_PART_SERIES - 1), ..row },
    ]))));
    let mut pss: Vec<_> = [corrupted_part(dir.path()), good_part]
        .into_iter()
        .map(|p| PartSearch::new(p, Arc::clone(&tsids), tr))
        .collect();
    let mut items = Vec::new();
    for (i, ps) in pss.iter_mut().enumerate() {
        assert!(ps.next_block().unwrap());
        items.push((ps.block_ref.bh.sort_key(), i));
    }
    let mut pts = PartitionSearch { pss, heap: MinHeap::new(items), ..PartitionSearch::default() };
    let err = loop {
        match pts.next_block() {
            Ok(is_found) => assert!(is_found, "missing error"),
            Err(e) => break format!("{e:#}"),
        }
    };
    assert!(
        err.starts_with("cannot obtain the next block to search in the partition: cannot read index block"),
        "{err}"
    );
    for _ in 0..3 {
        assert_eq!(format!("{:#}", pts.next_block().unwrap_err()), err);
        assert!(pts.block_ref().is_none());
    }
}
