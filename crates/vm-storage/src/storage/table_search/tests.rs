use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use anyhow::ensure;

use super::*;
use crate::go_rand::Rand;
use crate::storage::block::Block;
use crate::storage::inmemory_part::tests::metric_id;
use crate::storage::part_search::tests::{check_equal_raw_blocks, get_test_expected_raw_blocks, new_test_raw_blocks};
use crate::storage::raw_block::RawBlock;
use crate::storage::raw_row::RawRow;
use crate::storage::table::TableMetrics;
use crate::storage::table::tests::open_test_table;
use crate::storage::time::MSEC_PER_DAY;

const RETENTION_MSECS: i64 = 100 * 12 * 31 * MSEC_PER_DAY;

#[test]
fn table_search() {
    let mut rng = Rand::new(1);
    let mut data = TimeRange::from_partition_timestamp(clock::now_millis());
    data.min_timestamp -= 5 * 365 * MSEC_PER_DAY;
    let (min, max) = (data.min_timestamp, data.max_timestamp);
    // The time range, partitions count, the max number of parts per partition, the max number of rows per part and
    // the number of series.
    let mut f = |name: &str, min_timestamp, max_timestamp, counts: [usize; 4]| {
        check_table_search(name, &mut rng, data, TimeRange { min_timestamp, max_timestamp }, counts);
    };
    f("SinglePartition", min + 4000, max - 4000, [1, 10, 1000, 10]);
    f("SinglePartPerPartition", min + 4000, max - 4000, [12, 1, 1000, 10]);
    f("SingleRowPerPartition", min + 4000, max - 4000, [12, 20, 1, 10]);
    f("SingleTSID", min + 4000, max - 4000, [12, 5, 1000, 1]);
    f("ManyPartitions", min + 4000, max - 4000, [20, 10, 30, 20]);
    f("ManyTSIDs", min + 4000, max - 4000, [2, 5, 5000, 1000]);
    f("ExactTimeRange", min, max, [2, 5, 1000, 10]);
    f("InnerTimeRange", min + 4000, max - 4000, [2, 5, 1000, 10]);
    f("OuterTimeRange", min - 1_000_000, max + 1_000_000, [2, 5, 1000, 10]);
    f("LowTimeRange", min - 2_000_000, min - 1_000_000, [2, 5, 1000, 10]);
    f("HighTimeRange", max + 1_000_000, max + 2_000_000, [2, 5, 1000, 10]);
    f("LowerEndTimeRange", min - 1_000_000, max - 4000, [2, 5, 1000, 10]);
    f("HigherEndTimeRange", min + 4000, max + 1_000_000, [2, 5, 1000, 10]);
}

fn check_table_search(
    name: &str,
    rng: &mut Rand,
    data: TimeRange,
    tr: TimeRange,
    [partitions_count, max_parts_per_partition, max_rows_per_part, tsids_count]: [usize; 4],
) {
    // Generate tsids to search.
    let mut tsids: Vec<_> = (0..25).map(|_| metric_id(rng.intn(tsids_count * 2) as u64)).collect();
    tsids.sort_unstable();
    let tsids = Arc::new(tsids);

    // Generate the expected blocks.
    let mut rows_count = 0;
    let mut expected = Vec::new();
    let mut ptr = TimeRange::from_partition_timestamp(data.min_timestamp);
    let mut rowss = Vec::new();
    for _ in 0..partitions_count {
        for _ in 0..rng.intn(max_parts_per_partition) + 1 {
            let mut rows = Vec::new();
            let mut timestamp = ptr.min_timestamp;
            for _ in 0..rng.intn(max_rows_per_part) + 1 {
                let r = RawRow {
                    tsid: metric_id(rng.intn(tsids_count) as u64),
                    timestamp,
                    value: (rng.norm_float64() * 1e5).trunc(),
                    precision_bits: 24,
                };
                timestamp += rng.intn(10_000) as i64 + 1;
                if timestamp > ptr.max_timestamp {
                    break;
                }
                rows.push(r);
                rows_count += 1;
            }
            expected.extend(get_test_expected_raw_blocks(&rows, &tsids, tr));
            rowss.push(rows);
        }
        // Go to the next partition.
        ptr = TimeRange::from_partition_timestamp(ptr.max_timestamp + 1);
        if ptr.max_timestamp > data.max_timestamp {
            break;
        }
    }
    expected.sort_by_key(|rb| (rb.tsid, rb.timestamps[0]));

    // Create a table from rowss and test search on it.
    let dir = tempfile::tempdir().unwrap();
    let tb = open_test_table(dir.path(), RETENTION_MSECS);
    for rows in &rowss {
        tb.must_add_rows(rows);
        // Flush rows to parts.
        tb.debug_flush();
    }
    check(name, &tb, &tsids, tr, &expected, None);
    tb.must_close();

    // Open the created table and test search on it.
    let tb = open_test_table(dir.path(), RETENTION_MSECS);
    check(name, &tb, &tsids, tr, &expected, Some(rows_count));
    tb.must_close();
}

fn check(
    name: &str,
    tb: &Arc<Table>,
    tsids: &Arc<Vec<Tsid>>,
    tr: TimeRange,
    expected: &[RawBlock],
    rows_count: Option<u64>,
) {
    let f = || check_serial(tb, tsids, tr, expected, rows_count);
    f().unwrap_or_else(|e| panic!("{name}: unexpected error in serial table search: {e:#}"));

    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..5 {
            let tx = tx.clone();
            s.spawn(move || tx.send(f()));
        }
        for _ in 0..5 {
            // Go uses 1 second. It is too small for slow machines, which run other tests at the same time.
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(result) => {
                    result.unwrap_or_else(|e| panic!("{name}: unexpected error in concurrent table search: {e:#}"));
                }
                Err(RecvTimeoutError::Timeout) => panic!("{name}: timeout in concurrent table search"),
                Err(e) => panic!("{name}: {e}"),
            }
        }
    });
}

fn check_serial(
    tb: &Table,
    tsids: &Arc<Vec<Tsid>>,
    tr: TimeRange,
    expected: &[RawBlock],
    rows_count: Option<u64>,
) -> Result<()> {
    // Verify rows count only on the table opened from file. The online created table may not contain all the rows,
    // since they may race with raw rows flusher.
    let check_rows_count = || {
        let mut m = TableMetrics::default();
        tb.update_metrics(&mut m);
        let got = m.total.total_rows_count();
        ensure!(rows_count.is_none_or(|want| got == want), "unexpected rows count; got {got}; want {rows_count:?}");
        Ok(())
    };
    check_rows_count()?;

    let mut bs = Vec::new();
    let mut ts = TableSearch::new(tb, tsids, tr)?;
    while ts.next_block()? {
        let mut b = Block::default();
        ts.block_ref().unwrap().must_read_block(&mut b);
        bs.push(b);
    }
    drop(ts);
    check_equal_raw_blocks(&new_test_raw_blocks(bs, tr), expected).context("unequal blocks")?;
    check_rows_count()?;

    // verify that empty tsids returns empty result
    let mut ts = TableSearch::new(tb, &Arc::default(), tr)?;
    ensure!(!ts.next_block()?, "unexpected block got for an empty tsids list");
    Ok(())
}
