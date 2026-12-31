use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::shards::{MAX_RAW_ROWS_IDLE_FLUSHES, RawRowsShard};
use super::*;
use crate::go_rand::Rand;
use crate::storage::block_stream_reader::BlockStreamReader;
use crate::storage::inmemory_part::InmemoryPart;
use crate::storage::inmemory_part::tests::metric_id;

#[test]
fn raw_rows_shard_releases_idle_buffer() {
    let rrs = RawRowsShard::default();
    let len = || rrs.inner.lock().rows.len();
    let has_buffer = || rrs.inner.lock().rows.has_buffer();
    let flush = |current_time_ms, is_final| {
        let mut dst = Vec::new();
        rrs.append_raw_rows_to_flush(&mut dst, current_time_ms, is_final);
        dst
    };

    let rows_to_add = [1, 2].map(|timestamp| RawRow { timestamp, ..RawRow::default() });
    let (rows, rows_to_flush) = rrs.add_rows(rrs.inner.lock(), &rows_to_add);
    assert!(rows.is_empty() && rows_to_flush.is_none(), "unexpected rows left after add_rows");
    assert_eq!(len(), rows_to_add.len());

    // The first flush after the deadline moves the buffered rows to dst and keeps the buffer.
    let current_time_ms = rrs.flush_deadline_ms.load(Ordering::Relaxed);
    let dst = flush(current_time_ms, false);
    assert_eq!(dst.iter().map(RawRows::len).collect::<Vec<_>>(), [rows_to_add.len()]);
    assert!(has_buffer(), "the buffer must be kept right after the flush");

    // The buffer must be kept while the shard stays empty for less than MAX_RAW_ROWS_IDLE_FLUSHES ticks.
    for i in 1..MAX_RAW_ROWS_IDLE_FLUSHES {
        assert!(flush(current_time_ms, false).is_empty(), "unexpected rows to flush from empty shard");
        assert!(has_buffer(), "the buffer is released too early after {i} idle flushes");
    }

    // The next idle tick releases the buffer.
    flush(current_time_ms, false);
    assert!(!has_buffer(), "the buffer must be released after {MAX_RAW_ROWS_IDLE_FLUSHES} idle flushes");

    // The released shard must accept new rows.
    rrs.add_rows(rrs.inner.lock(), &rows_to_add);
    assert_eq!(len(), rows_to_add.len());
    assert_eq!(rrs.inner.lock().idle_flushes, 0);

    // A final flush must not release the buffer.
    for _ in 0..=2 * MAX_RAW_ROWS_IDLE_FLUSHES {
        flush(current_time_ms, true);
    }
    assert!(has_buffer(), "final flushes must not release the buffer");
}

fn random_rows(rng: &mut Rand, count: usize, series: usize) -> Vec<RawRow> {
    (0..count)
        .map(|_| {
            let mut tsid = metric_id(rng.intn(series) as u64);
            tsid.metric_group_id = tsid.metric_id.wrapping_mul(0x1234_5678_9ABC_DEF1) >> 60;
            RawRow {
                tsid,
                timestamp: rng.intn(1_000_000) as i64,
                value: rng.intn(1_000_000) as f64,
                precision_bits: 64,
            }
        })
        .collect()
}

fn sorted(rows: impl IntoIterator<Item = RawRow>) -> Vec<(Tsid, i64, i64)> {
    let mut rows: Vec<_> = rows.into_iter().map(|r| (r.tsid, r.timestamp, r.value as i64)).collect();
    rows.sort_unstable();
    rows
}

fn read_rows(rowss: &mut [RawRows]) -> Vec<RawRow> {
    let mut bsr = BlockStreamReader::from_inmemory_part(Arc::new(InmemoryPart::from_raw_rowss(rowss, None)));
    let mut result = Vec::new();
    while bsr.next_block().unwrap() {
        let b = bsr.block();
        b.unmarshal_data().unwrap();
        let bh = *b.header();
        let (timestamps, values) = b.rows();
        result.extend(timestamps.iter().zip(values).map(|(&timestamp, &v)| RawRow {
            tsid: bh.tsid,
            timestamp,
            value: esm_encoding::decimal::to_float(v, bh.scale),
            precision_bits: bh.precision_bits,
        }));
    }
    result
}

/// Buffers keep their series tables between uses, so check that this doesn't mix up series.
#[test]
fn shards_keep_all_the_rows() {
    let mut rng = Rand::new(1);
    let shards = RawRowsShards::new();
    for series in [10, 50_000, 300, 1] {
        for batch in [1, 100, 3 * MAX_RAW_ROWS_PER_SHARD + 7] {
            let rows = random_rows(&mut rng, batch, series);
            let got = std::cell::RefCell::new(Vec::new());
            let flush = |mut rowss: Vec<RawRows>| {
                if rowss.is_empty() {
                    return;
                }
                assert!(rowss.iter().all(|rows| rows.len() <= MAX_RAW_ROWS_PER_SHARD));
                got.borrow_mut().extend(read_rows(&mut rowss));
                rowss.into_iter().for_each(RawRows::recycle);
            };
            for rows in rows.chunks(10_000) {
                shards.add_rows(rows, flush);
            }
            assert_eq!(shards.len() + got.borrow().len(), rows.len());
            shards.flush(flush, true);
            assert_eq!(shards.len(), 0);
            assert!(sorted(got.into_inner()) == sorted(rows), "rows mismatch; series={series}, batch={batch}");
        }
    }
}

/// A part built directly from multiple buffers must be the same as the one built by merging separate parts.
#[test]
fn direct_conversion_equals_to_merge() {
    use std::sync::atomic::{AtomicBool, AtomicU64};

    use crate::storage::block_stream_writer::BlockStreamWriter;
    use crate::storage::merge::merge_block_streams;

    let mut rng = Rand::new(3);
    let mut deleted = esm_util::uint64set::Set::default();
    deleted.add(5);
    for retention_deadline in [0, 400_000] {
        // Unique timestamps make the order of samples deterministic; a single series has several blocks.
        let mut rowss = vec![Vec::new(); 6];
        for i in 0..100_000 {
            let series = if i % 4 == 0 { 7 } else { rng.intn(2000) as u64 };
            let r =
                RawRow { tsid: metric_id(series), timestamp: i * 10, value: rng.intn(100) as f64, precision_bits: 64 };
            // Neighbour buffers overlap in time.
            rowss[(i / 20_000) as usize + rng.intn(2)].push(r);
        }

        let mut buffers: Vec<_> = rowss
            .iter()
            .map(|rows| {
                let mut buffer = RawRows::default();
                buffer.extend(rows);
                buffer
            })
            .collect();
        let mut filter = RowsFilter { deleted_metric_ids: &deleted, retention_deadline, rows_deleted: 0 };
        let direct = InmemoryPart::from_raw_rowss(&mut buffers, Some(&mut filter));

        let mut bsrs: Vec<_> = rowss
            .iter()
            .map(|rows| BlockStreamReader::from_inmemory_part(Arc::new(InmemoryPart::from_rows(rows))))
            .collect();
        let mut merged = InmemoryPart::default();
        let bsw = BlockStreamWriter::from_inmemory_part(&mut merged, -5);
        let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
        let stop = AtomicBool::new(false);
        let deadline = retention_deadline;
        let ph =
            merge_block_streams(bsw, &mut bsrs, Some(&stop), &deleted, deadline, &rows_merged, &rows_deleted).unwrap();
        merged.ph = ph;

        let rows = |mp: InmemoryPart| {
            let mut bsr = BlockStreamReader::from_inmemory_part(Arc::new(mp));
            let mut rows = Vec::new();
            while bsr.next_block().unwrap() {
                let b = bsr.block();
                b.unmarshal_data().unwrap();
                let bh = *b.header();
                let (timestamps, values) = b.rows();
                assert!(values.len() <= crate::storage::block::MAX_ROWS_PER_BLOCK);
                rows.extend(timestamps.iter().zip(values).map(|(&timestamp, &v)| RawRow {
                    tsid: bh.tsid,
                    timestamp,
                    value: esm_encoding::decimal::to_float(v, bh.scale),
                    precision_bits: bh.precision_bits,
                }));
            }
            // Merges keep outdated samples in the blocks, which aren't merged with others.
            rows.retain(|r| r.timestamp >= retention_deadline);
            sorted(rows)
        };
        assert!(rows(direct) == rows(merged), "retention_deadline={retention_deadline}");
    }
}

/// Rows added later must not be flushed before rows added earlier to another shard. Otherwise a crash loses older rows
/// while newer ones survive.
#[test]
fn due_shard_flushes_the_other_shards_too() {
    let shards = RawRowsShards::new();
    let add = |shard: usize, timestamp: i64, deadline_ms: i64| {
        let shard = &shards.shards[shard].0;
        shard.add_rows(shard.inner.lock(), &[RawRow { timestamp, ..RawRow::default() }]);
        shard.flush_deadline_ms.store(deadline_ms, Ordering::Relaxed);
    };
    if shards.shards.len() < 2 {
        return;
    }
    let flushed = || {
        let count = std::cell::Cell::new(0);
        shards.flush(|rowss| count.set(count.get() + rowss.iter().map(RawRows::len).sum::<usize>()), false);
        count.get()
    };

    // Nothing is due. An empty shard with an expired deadline must not trigger the flush.
    add(0, 1, i64::MAX);
    assert_eq!((flushed(), shards.len()), (0, 1));

    // The second shard is due, so the first one is flushed with it.
    add(1, 2, 0);
    assert_eq!((flushed(), shards.len()), (2, 0));
}
