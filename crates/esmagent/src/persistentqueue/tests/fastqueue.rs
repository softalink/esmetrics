//! `fastqueue_test.go`
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use esm_testutil::with_go_timeout;
use parking_lot::Mutex;
use tempfile::TempDir;

use super::super::{FastQueue, OpenFastQueueOpts};

fn new_path(name: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

fn must_open(path: &Path, max_inmemory_blocks: usize, is_pq_disabled: bool) -> FastQueue {
    let opts = OpenFastQueueOpts { max_inmemory_blocks, is_pq_disabled, ..OpenFastQueueOpts::default() };
    FastQueue::must_open(path, "foobar", opts)
}

fn write(fq: &FastQueue, block: &str) {
    assert!(fq.try_write_block(block.as_bytes()), "try_write_block must return true in this context");
}

fn read(fq: &FastQueue) -> String {
    let mut buf = Vec::new();
    assert!(fq.must_read_block(&mut buf));
    String::from_utf8(buf).unwrap()
}

fn numbered_blocks(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("block {i}")).collect()
}

#[test]
fn fast_queue_open_close() {
    let (_dir, path) = new_path("fast-queue-open-close");
    for _ in 0..10 {
        must_open(&path, 100, false).must_close();
    }
}

#[test]
fn fast_queue_write_read_inmemory() {
    let (_dir, path) = new_path("fast-queue-write-read-inmemory");
    let capacity = 100;
    let fq = must_open(&path, capacity, false);
    assert_eq!(fq.get_inmemory_queue_len(), 0);
    let blocks = numbered_blocks(capacity);
    for block in &blocks {
        write(&fq, block);
    }
    assert_eq!(fq.get_inmemory_queue_len(), capacity);
    for block in &blocks {
        assert_eq!(read(&fq), *block);
    }
    fq.must_close();
}

#[test]
fn fast_queue_write_read_mixed() {
    let (_dir, path) = new_path("fast-queue-write-read-mixed");
    let capacity = 100;
    let fq = must_open(&path, capacity, false);
    assert_eq!(fq.get_pending_bytes(), 0);
    let blocks = numbered_blocks(2 * capacity);
    for block in &blocks {
        write(&fq, block);
    }
    assert_ne!(fq.get_pending_bytes(), 0);
    for block in &blocks {
        assert_eq!(read(&fq), *block);
    }
    assert_eq!(fq.get_pending_bytes(), 0);
    fq.must_close();
}

#[test]
fn fast_queue_write_read_with_closes() {
    let (_dir, path) = new_path("fast-queue-write-read-with-closes");
    let capacity = 100;
    let mut fq = must_open(&path, capacity, false);
    assert_eq!(fq.get_pending_bytes(), 0);
    let blocks = numbered_blocks(2 * capacity);
    for block in &blocks {
        write(&fq, block);
        fq.must_close();
        fq = must_open(&path, capacity, false);
    }
    assert_ne!(fq.get_pending_bytes(), 0);
    for block in &blocks {
        assert_eq!(read(&fq), *block);
        fq.must_close();
        fq = must_open(&path, capacity, false);
    }
    assert_eq!(fq.get_pending_bytes(), 0);
    fq.must_close();
}

#[test]
fn fast_queue_read_unblock_by_close() {
    let (_dir, path) = new_path("fast-queue-read-unblock-by-close");
    let fq = must_open(&path, 123, false);
    with_go_timeout(Duration::from_secs(1), || {
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut data = Vec::new();
                assert!(!fq.must_read_block(&mut data), "unexpected ok=true");
                assert!(data.is_empty(), "unexpected non-empty data={data:?}");
            });
            fq.must_close();
        });
    });
}

#[test]
fn fast_queue_read_unblock_by_write() {
    let (_dir, path) = new_path("fast-queue-read-unblock-by-write");
    let fq = must_open(&path, 13, false);
    let block = "foodsafdsaf sdf";
    with_go_timeout(Duration::from_secs(1), || {
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(read(&fq), block));
            write(&fq, block);
        });
    });
    fq.must_close();
}

#[test]
fn fast_queue_read_write_concurrent() {
    let (_dir, path) = new_path("fast-queue-read-write-concurrent");
    let mut fq = must_open(&path, 5, false);
    let blocks = numbered_blocks(1000);
    let remaining: Mutex<HashSet<String>> = Mutex::new(blocks.iter().cloned().collect());

    std::thread::scope(|s| {
        // Start readers
        for _ in 0..10 {
            s.spawn(|| {
                let mut data = Vec::new();
                while fq.must_read_block(&mut data) {
                    let block = String::from_utf8(std::mem::take(&mut data)).unwrap();
                    assert!(remaining.lock().remove(&block), "unexpected data read from the queue: {block:?}");
                }
            });
        }
        // Start writers, feed them and wait until they finish
        let (tx, rx) = crossbeam_channel::bounded::<&String>(0);
        let (fq, rx) = (&fq, &rx);
        std::thread::scope(|s| {
            for _ in 0..10 {
                s.spawn(move || {
                    for block in rx {
                        write(fq, block);
                    }
                });
            }
            for block in &blocks {
                tx.send(block).unwrap();
            }
            drop(tx);
        });
        // wait for a while, so readers could catch up
        std::thread::sleep(Duration::from_millis(100));
        fq.must_close();
    });

    // Collect the remaining data
    fq = must_open(&path, 5, false);
    let mut remaining = remaining.into_inner();
    with_go_timeout(Duration::from_secs(5), || {
        while !remaining.is_empty() {
            let block = read(&fq);
            assert!(remaining.remove(&block), "unexpected data read from fq: {block:?}");
        }
    });
    fq.must_close();
}

#[test]
fn fast_queue_write_read_with_disabled_pq() {
    let (_dir, path) = new_path("fast-queue-write-read-inmemory-disabled-pq");
    let capacity = 20;
    let fq = must_open(&path, capacity, true);
    assert_eq!(fq.get_inmemory_queue_len(), 0);
    let blocks = numbered_blocks(capacity);
    for block in &blocks {
        write(&fq, block);
    }
    assert!(!fq.try_write_block(b"error-block"), "expect false due to full queue");

    fq.must_close();
    let fq = must_open(&path, capacity, true);
    for block in &blocks {
        assert_eq!(read(&fq), *block);
    }
    fq.must_close();
}

#[test]
fn fast_queue_write_read_with_ignore_disabled_pq() {
    let (_dir, path) = new_path("fast-queue-write-read-inmemory-disabled-pq-force-write");
    let capacity = 20;
    let fq = must_open(&path, capacity, true);
    assert_eq!(fq.get_inmemory_queue_len(), 0);
    let mut blocks = numbered_blocks(capacity);
    for block in &blocks {
        write(&fq, block);
    }
    assert!(!fq.try_write_block(b"error-block"), "expect false due to full queue");
    for i in 0..capacity {
        let block = format!("block {i}-{i}");
        fq.must_write_block_ignore_disabled_pq(block.as_bytes());
        blocks.push(block);
    }

    fq.must_close();
    let fq = must_open(&path, capacity, true);
    for block in &blocks {
        assert_eq!(read(&fq), *block);
    }
    fq.must_close();
}

#[test]
fn fast_queue_write_read_with_prioritize_inmemory() {
    let (_dir, path) = new_path("fast-queue-write-read-inmemory-disabled-pq-force-write");
    let capacity = 20;
    let opts = OpenFastQueueOpts {
        max_inmemory_blocks: capacity,
        prioritize_inmemory_data: true,
        ..OpenFastQueueOpts::default()
    };
    let fq = FastQueue::must_open(&path, "foobar", opts);
    assert_eq!(fq.get_inmemory_queue_len(), 0);
    let mut blocks = numbered_blocks(capacity);
    for block in &blocks {
        write(&fq, block);
    }
    assert_eq!(fq.get_inmemory_queue_len(), capacity);
    for i in 0..capacity {
        let block = format!("block {i}-{i}");
        write(&fq, &block);
        blocks.push(block);
    }
    // in case of capacity exceed last element is written into file-based queue
    assert_eq!(fq.get_inmemory_queue_len(), capacity - 1);

    // make sure that recently ingested elemements returned first
    for block in &blocks[capacity + 1..] {
        let mut buf = Vec::new();
        assert!(fq.must_read_inmemory_block_blocking(&mut buf));
        assert_eq!(buf, block.as_bytes());
    }
    for block in &blocks[..capacity + 1] {
        assert_eq!(read(&fq), *block);
    }
    fq.must_close();
}
