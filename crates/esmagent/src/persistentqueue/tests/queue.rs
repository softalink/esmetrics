//! `persistentqueue_test.go`
use std::path::{Path, PathBuf};

use esm_fs::fs;
use tempfile::TempDir;

use super::super::metainfo::METAINFO_FILENAME;
use super::super::{DEFAULT_CHUNK_FILE_SIZE, Metainfo, queue::Queue};

fn new_path(name: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

#[test]
fn queue_open_close() {
    let (_dir, path) = new_path("queue-open-close");
    for _ in 0..3 {
        let mut q = Queue::must_open(&path, "foobar", 0);
        assert_eq!(q.get_pending_bytes(), 0);
        q.must_close();
    }
}

fn must_create_file(path: &Path, contents: &str) {
    fs::must_write_sync(path, contents.as_bytes());
}

fn chunk_name(offset: u64) -> String {
    format!("{offset:016X}")
}

fn write_metainfo(path: &Path, name: &str, reader_offset: u64, writer_offset: u64) {
    let mi = Metainfo { name: name.to_owned(), reader_offset, writer_offset };
    mi.write_to_file(&path.join(METAINFO_FILENAME)).unwrap();
}

/// Opens and closes a queue named `name` in a directory filled by `prepare`.
fn check_open(dir_name: &str, name: &str, prepare: impl FnOnce(&Path)) {
    let (_dir, path) = new_path(dir_name);
    std::fs::create_dir_all(&path).unwrap();
    prepare(&path);
    let mut q = Queue::must_open(&path, name, 0);
    q.must_close();
}

#[test]
fn queue_open() {
    check_open("queue-open-invalid-metainfo", "foobar", |path| {
        must_create_file(&path.join(METAINFO_FILENAME), "foobarbaz");
    });
    check_open("queue-open-junk-files-and-dir", "foobar", |path| {
        write_metainfo(path, "foobar", 0, 0);
        must_create_file(&path.join("junk-file"), "foobar");
        std::fs::create_dir(path.join("junk-dir")).unwrap();
    });
    check_open("queue-open-invalid-chunk-offset", "foobar", |path| {
        write_metainfo(path, "foobar", 0, 0);
        must_create_file(&path.join(chunk_name(1234)), "qwere");
    });
    check_open("queue-open-too-new-chunk", "foobar", |path| {
        write_metainfo(path, "foobar", 0, 0);
        must_create_file(&path.join(chunk_name(100 * DEFAULT_CHUNK_FILE_SIZE)), "asdf");
    });
    check_open("queue-open-too-old-chunk", "foobar", |path| {
        write_metainfo(path, "foobar", DEFAULT_CHUNK_FILE_SIZE, DEFAULT_CHUNK_FILE_SIZE);
        must_create_file(&path.join(chunk_name(0)), "adfsfd");
    });
    check_open("queue-open-too-big-reader-offset", "foobar", |path| {
        write_metainfo(path, "foobar", DEFAULT_CHUNK_FILE_SIZE + 123, 0);
    });
    check_open("queue-open-metainfo-dir", "foobar", |path| {
        std::fs::create_dir(path.join(METAINFO_FILENAME)).unwrap();
    });
    check_open("too-small-reader-file", "foobar", |path| {
        write_metainfo(path, "foobar", 123, 123);
        must_create_file(&path.join(chunk_name(0)), "sdf");
    });
    // invalid-writer-file-size
    check_open("too-small-reader-file", "foobar", |path| {
        write_metainfo(path, "foobar", 0, 0);
        must_create_file(&path.join(chunk_name(0)), "sdfdsf");
    });
    check_open("invalid-queue-name", "baz", |path| {
        write_metainfo(path, "foobar", 0, 0);
        must_create_file(&path.join(chunk_name(0)), "sdf");
    });
}

#[test]
fn queue_reset_if_empty() {
    let (_dir, path) = new_path("queue-reset-if-empty");
    let mut q = Queue::must_open(&path, "foobar", 0);
    let block = vec![0; 1024 * 1024];
    let mut buf = Vec::new();
    for _ in 0..10 {
        for _ in 0..10 {
            q.must_write_block(&block);
            buf.clear();
            assert!(q.must_read_block_nonblocking(&mut buf));
        }
        q.reset_if_empty();
        assert_eq!(q.get_pending_bytes(), 0, "unexpected non-zero pending bytes after queue reset");
        q.reset_if_empty();
        assert_eq!(q.get_pending_bytes(), 0, "unexpected non-zero pending bytes after queue reset");
    }
    q.must_close();
}

fn write_blocks(q: &mut Queue, j: usize) -> Vec<String> {
    let blocks: Vec<String> = (0..10).map(|i| format!("block {j}+{i}")).collect();
    for block in &blocks {
        q.must_write_block(block.as_bytes());
    }
    assert!(q.get_pending_bytes() > 0, "pending bytes must be greater than 0");
    blocks
}

fn read_blocks(q: &mut Queue, blocks: &[String]) {
    let mut buf = Vec::new();
    for block in blocks {
        buf.clear();
        assert!(q.must_read_block_nonblocking(&mut buf));
        assert_eq!(buf, block.as_bytes());
    }
    assert_eq!(q.get_pending_bytes(), 0);
}

#[test]
fn queue_write_read() {
    let (_dir, path) = new_path("queue-write-read");
    let mut q = Queue::must_open(&path, "foobar", 0);
    for j in 0..5 {
        let blocks = write_blocks(&mut q, j);
        read_blocks(&mut q, &blocks);
    }
    q.must_close();
}

#[test]
fn queue_write_close_read() {
    let (_dir, path) = new_path("queue-write-close-read");
    let mut q = Queue::must_open(&path, "foobar", 0);
    for j in 0..5 {
        let blocks = write_blocks(&mut q, j);
        q.must_close();
        q = Queue::must_open(&path, "foobar", 0);
        assert!(q.get_pending_bytes() > 0, "pending bytes must be greater than 0");
        read_blocks(&mut q, &blocks);
    }
    q.must_close();
}

const CHUNK_FILE_SIZE: u64 = 100;
const SMALL_BLOCK_SIZE: u64 = 20;

#[test]
fn queue_chunk_management_simple() {
    let (_dir, path) = new_path("queue-chunk-management-simple");
    let mut q = Queue::must_open_internal(&path, "foobar", CHUNK_FILE_SIZE, SMALL_BLOCK_SIZE, 0);
    let blocks: Vec<String> = (0..100).map(|i| format!("block {i}")).collect();
    for block in &blocks {
        q.must_write_block(block.as_bytes());
    }
    assert_ne!(q.get_pending_bytes(), 0);
    read_blocks(&mut q, &blocks);
    q.must_close();
}

#[test]
fn queue_chunk_management_periodic_close() {
    let (_dir, path) = new_path("queue-chunk-management-periodic-close");
    let open = || Queue::must_open_internal(&path, "foobar", CHUNK_FILE_SIZE, SMALL_BLOCK_SIZE, 0);
    let mut q = open();
    let blocks: Vec<String> = (0..100).map(|i| format!("block {i}")).collect();
    for block in &blocks {
        q.must_write_block(block.as_bytes());
        q.must_close();
        q = open();
    }
    assert_ne!(q.get_pending_bytes(), 0);
    for block in &blocks {
        let mut data = Vec::new();
        assert!(q.must_read_block_nonblocking(&mut data));
        assert_eq!(data, block.as_bytes());
        q.must_close();
        q = open();
    }
    assert_eq!(q.get_pending_bytes(), 0);
    q.must_close();
}

#[test]
fn queue_limited_size() {
    const MAX_PENDING_BYTES: u64 = 1000;
    let (_dir, path) = new_path("queue-limited-size");
    let mut q = Queue::must_open(&path, "foobar", MAX_PENDING_BYTES as i64);

    // Check that small blocks are successfully buffered and read
    let blocks: Vec<String> = (0..10).map(|i| format!("block_{i}")).collect();
    for block in &blocks {
        q.must_write_block(block.as_bytes());
    }
    let mut buf = Vec::new();
    for block in &blocks {
        buf.clear();
        assert!(q.must_read_block_nonblocking(&mut buf));
        assert_eq!(buf, block.as_bytes());
    }

    // Make sure that old blocks are dropped on queue size overflow
    for i in 0..MAX_PENDING_BYTES {
        q.must_write_block(i.to_string().as_bytes());
    }
    assert!(q.get_pending_bytes() <= MAX_PENDING_BYTES, "too many pending bytes: {}", q.get_pending_bytes());
    buf.clear();
    assert!(q.must_read_block_nonblocking(&mut buf));
    let block_num: usize = std::str::from_utf8(&buf).unwrap().parse().unwrap();
    assert!(block_num >= 20, "too small block number: {block_num}; it looks like it wasn't dropped");

    // Try writing a block with too big size
    q.must_write_block(&vec![0; MAX_PENDING_BYTES as usize + 1]);
    assert_eq!(q.get_pending_bytes(), 0, "unexpected non-empty queue after writing a block with too big size");
    q.must_close();
}

/// A broken chunk is skipped, and the blocks of the following chunks are read.
#[test]
fn queue_skips_broken_chunks() {
    let f = |data: &[u8]| {
        let (_dir, path) = new_path("queue-broken-chunk");
        let open = || Queue::must_open_internal(&path, "foobar", CHUNK_FILE_SIZE, SMALL_BLOCK_SIZE, 0);
        let mut q = open();
        for i in 0..20 {
            q.must_write_block(format!("block {i:02}").as_bytes());
        }
        q.must_close();
        let blocks_per_chunk = std::fs::metadata(path.join(chunk_name(0))).unwrap().len() / 16;
        std::fs::write(path.join(chunk_name(0)), data).unwrap();
        let mut q = open();
        let mut buf = Vec::new();
        assert!(q.must_read_block_nonblocking(&mut buf));
        assert_eq!(buf, format!("block {blocks_per_chunk:02}").as_bytes());
        q.must_close();

        // The queue becomes empty if there are no more chunks.
        let (_dir, path) = new_path("queue-broken-last-chunk");
        let mut q = Queue::must_open(&path, "foobar", 0);
        q.must_write_block(b"some block");
        q.must_close();
        std::fs::write(path.join(chunk_name(0)), [data, &[0; 18]].concat()).unwrap();
        let mut q = Queue::must_open(&path, "foobar", 0);
        assert!(!q.must_read_block_nonblocking(&mut buf));
        assert_eq!(q.get_pending_bytes(), 0);
        q.must_write_block(b"next");
        buf.clear();
        assert!(q.must_read_block_nonblocking(&mut buf));
        assert_eq!(buf, b"next");
        q.must_close();
    };
    f(b"");
    f(&[0; 8]);
    f(&[0xff; 30]);
}
