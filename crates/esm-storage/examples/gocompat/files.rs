//! Writes and dumps parts and partitions.
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use esm_storage::storage::block::Block;
use esm_storage::storage::block_stream_reader::BlockStreamReader;
use esm_storage::storage::block_stream_writer::BlockStreamWriter;
use esm_storage::storage::inmemory_part::InmemoryPart;
use esm_storage::storage::merge::merge_block_streams;
use esm_storage::storage::partition::{CancelCheck, IndexArgs, Partition, PartitionEnv, PartitionIndex};
use esm_storage::storage::partition_search::PartitionSearch;
use esm_util::uint64set::Set;

use crate::data::{START, rows};

struct NoIndex;

impl PartitionIndex for NoIndex {
    type Metrics = ();
    fn deleted_metric_ids(&self) -> Arc<Set> {
        Arc::default()
    }
    fn notify_read_write_mode(&self) {}
    fn debug_flush(&self) {}
    fn flush_to_disk(&self) {}
    fn create_snapshot_at(&self, _check_canceled: CancelCheck<'_>, _path: &Path) -> anyhow::Result<()> {
        Ok(())
    }
    fn update_metrics(&self, _m: &mut ()) {}
    fn must_close(&self) {}
}

fn open_index(_args: IndexArgs<'_>) -> NoIndex {
    NoIndex
}

fn env() -> Arc<PartitionEnv> {
    Arc::new(PartitionEnv { retention_msecs: 100 * 365 * 24 * 3600 * 1000, is_read_only: Arc::default() })
}

fn part_paths(dir: &Path) -> Vec<PathBuf> {
    (0..4).map(|i| dir.join(format!("part{i}"))).collect()
}

fn merge(src_paths: &[PathBuf], dst_path: &Path) {
    let mut bsrs: Vec<_> = src_paths.iter().map(|path| BlockStreamReader::from_file_part(path)).collect();
    let bsw = BlockStreamWriter::from_file_part(dst_path, false, 3);
    let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
    let ph = merge_block_streams(bsw, &mut bsrs, None, &Set::default(), 0, &rows_merged, &rows_deleted);
    ph.unwrap().must_write_metadata(dst_path);
}

pub fn write(dir: &Path) {
    let dir = dir.join("rust");
    let paths = part_paths(&dir);
    let rowss = rows();
    for (path, rows) in paths.iter().zip(&rowss) {
        InmemoryPart::from_rows(rows).must_store_to_disk(path);
    }
    merge(&paths, &dir.join("merged"));

    let [small, big, indexdb] = ["small", "big", "indexdb"].map(|name| dir.join("partition").join(name));
    let pt = Partition::must_create(START, &small, &big, &indexdb, env(), open_index);
    for rows in &rowss {
        pt.add_rows(rows);
        // Every flush creates a separate part, unless it is merged in the background.
        pt.debug_flush();
    }
    pt.must_close();
}

fn dump_block(w: &mut impl Write, b: &mut Block) {
    b.unmarshal_data().unwrap();
    let bh = b.header();
    let (timestamps, values) = b.rows();
    let t = bh.tsid;
    writeln!(
        w,
        "{} {} {} {} min={} max={} scale={} bits={} rows={}",
        t.metric_group_id,
        t.job_id,
        t.instance_id,
        t.metric_id,
        bh.min_timestamp,
        bh.max_timestamp,
        bh.scale,
        bh.precision_bits,
        values.len()
    )
    .unwrap();
    for (ts, v) in timestamps.iter().zip(values) {
        writeln!(w, "{ts} {v}").unwrap();
    }
}

fn dump_part(part_path: &Path, dump_path: &Path) {
    let mut w = BufWriter::new(File::create(dump_path).unwrap());
    let mut bsr = BlockStreamReader::from_file_part(part_path);
    while bsr.next_block().unwrap() {
        dump_block(&mut w, bsr.block());
    }
    w.flush().unwrap();
}

fn dump_partition(pt: &Partition<NoIndex>, dump_path: &Path) {
    let mut w = BufWriter::new(File::create(dump_path).unwrap());
    let mut tsids: Vec<_> = rows().iter().flatten().map(|r| r.tsid).collect();
    tsids.sort_unstable();
    tsids.dedup();
    let mut pts = PartitionSearch::new(pt, &Arc::new(tsids), pt.time_range()).unwrap();
    let mut b = Block::default();
    while pts.next_block().unwrap() {
        pts.block_ref().unwrap().must_read_block(&mut b);
        dump_block(&mut w, &mut b);
    }
    w.flush().unwrap();
}

/// Dumps everything written by both sides.
pub fn read(dir: &Path) {
    for side in ["go", "rust"] {
        let dump_path = |name: &str| dir.join(format!("{side}-{name}.by-rust"));
        let paths = part_paths(&dir.join(side));
        for (i, path) in paths.iter().enumerate() {
            dump_part(path, &dump_path(&format!("part{i}")));
        }
        dump_part(&dir.join(side).join("merged"), &dump_path("merged"));
        // Merge the parts written by this side.
        let merged = dir.join(side).join("merged-by-rust");
        merge(&paths, &merged);
        dump_part(&merged, &dump_path("remerged"));

        let [small, big, indexdb] =
            ["small", "big", "indexdb"].map(|name| dir.join(side).join("partition").join(name).join("2026_01"));
        let pt = Partition::must_open(&small, &big, &indexdb, env(), open_index);
        dump_partition(&pt, &dump_path("partition"));
        pt.must_close();
    }
}
