//! `tmp_blocks_file_test.go`, and tests of the blocks received from a node.
use std::sync::mpsc;
use std::thread;

use esm_promql::searchutil::Deadline;
use esm_storage::storage::block::Block;
use esm_storage::storage::metric_name::MetricName;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::tsid::Tsid;
use esm_storage::tenant::Tenant;

use super::super::errors::find;
use super::super::search::Results;
use super::super::tmp_blocks_file::{
    TMP_BLOCKS_DIR, TMP_BLOCKS_DIR_TEST_LOCK, init_tmp_blocks_dir, max_inmemory_tmp_blocks_file,
};
use super::super::unpack::Buffers;
use super::*;

fn intn(n: i64) -> i64 {
    rand::random_range(0..n)
}

fn create_block() -> Block {
    let rows_count = intn(8000) + 1;
    let mut ts = intn(1_023_434);
    let (mut timestamps, mut values) = (Vec::new(), Vec::new());
    for i in 0..rows_count {
        ts += intn(1000) + 1;
        timestamps.push(ts);
        values.push(i * i + intn(20));
    }
    let mut b = Block::default();
    let tsid = Tsid { metric_id: 234_211, ..Default::default() };
    b.init(tsid, &timestamps, &values, intn(123) as i16, intn(63) as u8 + 1);
    b.marshal_data(0, 0);
    b
}

fn rows(b: &mut Block) -> (Vec<i64>, Vec<f64>) {
    b.unmarshal_data().unwrap();
    let (mut timestamps, mut values) = (Vec::new(), Vec::new());
    b.append_rows_with_time_range_filter(
        &mut timestamps,
        &mut values,
        TimeRange { min_timestamp: 0, max_timestamp: i64::MAX },
    );
    (timestamps, values)
}

fn test_tmp_blocks_file() {
    let max_size = max_inmemory_tmp_blocks_file() as u64;
    for size in [1024, 16 * 1024, max_size / 2, 2 * max_size] {
        let mut file = BlocksFile::new();
        // Write blocks until their summary size exceeds `size`.
        let mut blocks = Vec::new();
        let mut buf = Vec::new();
        while file.len() < size {
            let b = create_block();
            buf.clear();
            b.marshal(&mut buf);
            let addr = file.write(&buf, 123).unwrap();
            assert_eq!(addr.shard, 123, "unexpected shard");
            assert_eq!(addr.offset + u64::from(addr.size), file.len(), "unexpected {addr:?}");
            blocks.push((addr, b));
        }
        file.finalize().unwrap();

        // Read blocks in parallel and verify them
        let concurrency = 2;
        thread::scope(|scope| {
            for worker in 0..concurrency {
                let (file, blocks) = (&file, &blocks);
                scope.spawn(move || {
                    let mut buf = Vec::new();
                    for (addr, b) in blocks.iter().skip(worker).step_by(concurrency) {
                        let mut b = b.clone();
                        let mut b1 = Block::default();
                        assert!(b1.unmarshal(file.must_read_at(&mut buf, *addr)).unwrap().is_empty());
                        let want = rows(&mut b);
                        let got = rows(&mut b1);
                        assert_eq!(b1.rows_count(), b.rows_count(), "unexpected number of rows in tbf block");
                        assert_eq!(got.0, want.0, "unexpected timestamps");
                        assert_eq!(got.1, want.1, "unexpected values");
                    }
                });
            }
        });
    }
}

/// Runs `f` with a directory for temporary blocks.
fn with_tmp_dir(f: impl FnOnce()) {
    let _lock = TMP_BLOCKS_DIR_TEST_LOCK.lock();
    let dir = tempfile::tempdir().unwrap();
    init_tmp_blocks_dir(dir.path().to_str().unwrap());
    f();
}

#[test]
fn tmp_blocks_file_serial() {
    with_tmp_dir(test_tmp_blocks_file);
}

#[test]
fn tmp_blocks_file_write_failure() {
    with_tmp_dir(|| {
        // Emulate the disk write failure by pointing the directory to a non-existing one.
        let orig = TMP_BLOCKS_DIR.read().clone().unwrap();
        *TMP_BLOCKS_DIR.write() = Some(orig.join("non-existing-dir"));

        let mut file = BlocksFile::new();
        // Write blocks until the buffer is flushed to the file. The flush must fail.
        let b = vec![0; 64 * 1024];
        let attempts = max_inmemory_tmp_blocks_file() / b.len() + 2;
        let write_err = (0..attempts).find_map(|_| file.write(&b, 0).err()).expect("expecting an error from write");
        assert!(find::<TmpBlocksFileError>(&write_err).is_some());
        let write_err = format!("{write_err:#}");

        let err = file.write(&b, 0).expect_err("expecting an error from write after the failed write");
        assert_eq!(format!("{err:#}"), write_err);
        let err = file.finalize().expect_err("expecting an error from finalize after the failed write");
        assert_eq!(format!("{err:#}"), write_err);
        assert!(find::<TmpBlocksFileError>(&err).is_some());
    });
}

#[test]
fn tmp_blocks_file_concurrent() {
    with_tmp_dir(|| {
        let concurrency = 3;
        let (tx, rx) = mpsc::channel();
        for _ in 0..concurrency {
            let tx = tx.clone();
            thread::spawn(move || {
                test_tmp_blocks_file();
                tx.send(()).unwrap();
            });
        }
        for _ in 0..concurrency {
            rx.recv_timeout(std::time::Duration::from_secs(30)).expect("timeout or failed thread");
        }
    });
}

fn metric_block(name: &[u8], timestamps: &[i64]) -> Vec<u8> {
    let mut block = Block::default();
    block.init(Tsid::default(), timestamps, timestamps, 0, 64);
    block.marshal_data(0, 0);
    let mut dst = Vec::new();
    esm_encoding::encoding::marshal_bytes(&mut dst, name);
    block.marshal(&mut dst);
    dst
}

/// The names of the series with the shard and the number of the blocks of each of them.
fn series(shards: Vec<Shard>) -> Vec<(String, Vec<u32>)> {
    let (found, blocks, _) = merge_shards(shards);
    let heads: Vec<usize> = match &found.heads {
        Some(heads) => heads.iter().map(|&i| i as usize).collect(),
        None => (0..found.segments.len()).collect(),
    };
    let series = heads.into_iter().map(|mut segment| {
        let name = String::from_utf8(found.name(segment).to_vec()).unwrap();
        let mut shards = Vec::new();
        loop {
            let end = found.segments.get(segment + 1).map_or(blocks.len(), |s| s.first_block);
            shards.extend(blocks[found.segments[segment].first_block..end].iter().map(|addr| addr.shard));
            match found.segments[segment].next {
                0 => return (name, shards),
                next => segment = next as usize,
            }
        }
    });
    series.collect()
}

#[test]
fn repeated_request_replaces_its_blocks() {
    let mut shard = Shard::new(0, Arc::new(SampleCounters::new(1)), "");
    // The tenants are searched one after another.
    shard.start_request();
    shard.restart();
    shard.process(&metric_block(b"a", &[1, 2])).unwrap();
    shard.start_request();
    shard.restart();
    shard.process(&metric_block(b"b", &[1])).unwrap();
    shard.process(&metric_block(b"c", &[1, 2, 3])).unwrap();
    // The connection is broken here.
    shard.restart();
    assert_eq!((shard.found.samples, shard.blocks.len(), shard.found.names.as_slice()), (2, 1, &b"a"[..]));
    for name in [b"b", b"b", b"c"] {
        shard.process(&metric_block(name, &[1])).unwrap();
    }
    assert_eq!(shard.found.samples, 5);
    let want = [("a", vec![0]), ("b", vec![0, 0]), ("c", vec![0])];
    assert_eq!(series(vec![shard]), want.map(|(name, shards)| (name.to_owned(), shards)));
}

#[test]
fn blocks_of_nodes_are_joined() {
    let counters = Arc::new(SampleCounters::new(4));
    let new_shard = |id: usize, names: &[&[u8]]| {
        let mut shard = Shard::new(id, Arc::clone(&counters), "");
        shard.start_request();
        names.iter().for_each(|name| shard.process(&metric_block(name, &[1])).unwrap());
        shard
    };
    // The node 1 has failed.
    let shards = vec![new_shard(0, &[b"a", b"b"]), new_shard(2, &[b"b", b"b", b"c"]), new_shard(3, &[b"a"])];
    assert_eq!(counters.total(), 6);
    let mut got = series(shards);
    got.sort();
    let want = [("a", vec![0, 2]), ("b", vec![0, 1, 1]), ("c", vec![1])];
    assert_eq!(got, want.map(|(name, shards)| (name.to_owned(), shards)));
    assert!(series(Vec::new()).is_empty());
}

/// The updates of a series may be on other nodes.
#[test]
fn series_updates_of_nodes_are_joined() {
    let name = |project_id: u32, tags: &[(&str, &str)]| {
        let mut mn = MetricName { metric_group: b"foo".to_vec(), ..MetricName::default() };
        mn.tenant = Tenant { account_id: 1, project_id };
        tags.iter().for_each(|(key, value)| mn.add_tag(key, value));
        let mut name = Vec::new();
        mn.marshal(&mut name);
        name
    };
    let counters = Arc::new(SampleCounters::new(2));
    let mut shards: Vec<Shard> = (0..2).map(|id| Shard::new(id, Arc::clone(&counters), "rev")).collect();
    let mut process = |i: usize, name: &[u8], timestamps: &[i64]| shards[i].process(&metric_block(name, timestamps));
    process(0, &name(2, &[("rev", "3")]), &[20, 21]).unwrap();
    process(0, &name(2, &[]), &[10, 20, 30, 40]).unwrap();
    process(1, &name(2, &[("a", "b")]), &[1]).unwrap();
    process(1, &name(2, &[("rev", "2")]), &[19, 22]).unwrap();
    process(1, &name(2, &[("rev", "3")]), &[25]).unwrap();
    // The series of another tenant isn't updated.
    process(1, &name(3, &[]), &[20]).unwrap();

    // The updates of a failed attempt are forgotten.
    shards[1].start_request();
    shards[1].process(&metric_block(&name(2, &[("rev", "4")]), &[10, 40])).unwrap();
    shards[1].restart();
    shards[1].process(&metric_block(&name(2, &[("rev", "5")]), &[41])).unwrap();

    let err = shards[1].process(&metric_block(&name(2, &[("rev", "x")]), &[41])).unwrap_err();
    assert!(find::<TmpBlocksFileError>(&err).is_some());
    let want = r#"cannot write MetricBlock to temporary blocks file: cannot parse update revision from "rev" label value of series AccountID=1, ProjectID=2, foo{rev="x"}: strconv.ParseInt: parsing "x": invalid syntax"#;
    assert_eq!(format!("{err:#}"), want);
    shards[1].restart();
    shards[1].process(&metric_block(&name(2, &[("rev", "5")]), &[41])).unwrap();

    shards.iter_mut().for_each(|shard| shard.file.finalize().unwrap());
    let (found, blocks, files) = merge_shards(shards);
    let tr = TimeRange { min_timestamp: 0, max_timestamp: 100 };
    let results = Results { tr, found, blocks, files, deadline: Deadline::default(), is_multi_tenant: false };
    let mut b = Buffers::get();
    let mut got = Vec::new();
    for i in 0..results.found.len() {
        assert_eq!(results.unpack(i, &mut b).unwrap(), 0);
        let mn = &b.series.metric_name;
        got.push((mn.tenant.project_id, mn.tags.len(), b.series.timestamps.clone()));
    }
    assert_eq!(got, [(2, 0, vec![10, 19, 20, 21, 25, 30, 40, 41]), (2, 1, vec![1]), (3, 0, vec![20])]);
}

/// Nothing received from a node may cause a panic.
#[test]
fn invalid_blocks() {
    let valid = metric_block(b"foo", &[1, 5, 7]);
    RawBlock::parse(&valid).unwrap();
    for len in 0..valid.len() {
        assert!(RawBlock::parse(&valid[..len]).is_err(), "no error for {len} bytes");
    }
    assert!(RawBlock::parse(&[&valid[..], b"x"].concat()).is_err());
    for i in 0..valid.len() {
        for bit in 0..8 {
            let mut raw = valid.clone();
            raw[i] ^= 1 << bit;
            let mut shard = Shard::new(0, Arc::new(SampleCounters::new(1)), "");
            let _ = shard.process(&raw);
            let mut shard = Shard::new(0, Arc::new(SampleCounters::new(1)), "rev");
            let _ = shard.process(&raw);
        }
    }
}
