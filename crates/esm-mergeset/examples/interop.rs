//! The Rust half of the on-disk compatibility check with Go. See `interop/run.sh`.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use esm_mergeset::{Table, TableMetrics, TableSearch};

const PARTS: usize = 10;

/// The items of the part `n`. They must be the same as in `interop/main.go`.
fn part_items(n: usize) -> Vec<Vec<u8>> {
    let mut items = Vec::new();
    // Compressible items.
    items.extend((0..30_000).map(|i| format!("tag=some_common_value/{:08}", i * PARTS + n).into_bytes()));
    // Incompressible items, which are stored as is.
    let mut x = n as u64 + 1;
    let mut next = || {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (x >> 56) as u8
    };
    items.extend((0..5_000).map(|i| (0..i % 60).map(|_| next()).collect()));
    // Huge items produce big block headers, and thus many index blocks.
    items.extend((0..20).map(|i| (0..20_000 + i * 2_000).map(|_| next()).collect()));
    // The same items in every part, including the longest and the empty ones.
    items.extend([vec![b'z'; 64 * 1024], Vec::new(), b"dup".to_vec(), b"dup".to_vec()]);
    items
}

fn open(path: &Path, read_only: bool) -> Table {
    let second = Duration::from_secs(1);
    Table::must_open(path, second, None, second, None, Arc::new(AtomicBool::new(read_only)))
}

fn metrics(tb: &Table) -> TableMetrics {
    let mut m = TableMetrics::default();
    tb.update_metrics(&mut m);
    m
}

fn check(path: &Path) {
    let mut items: Vec<_> = (0..PARTS).flat_map(part_items).collect();
    items.sort_unstable();
    let tb = open(path, true);
    let parts = metrics(&tb).file_parts_count;
    let mut ts = TableSearch::new(&tb, false);
    ts.seek(b"");
    for (i, item) in items.iter().enumerate() {
        assert!(ts.next_item().unwrap(), "missing item {i}");
        assert!(ts.item() == item, "unexpected item {i}");
    }
    assert!(!ts.next_item().unwrap(), "superfluous item");
    for item in items.iter().step_by(97) {
        assert!(ts.first_item_with_prefix(item).unwrap(), "cannot find an item");
        assert!(ts.item() == item, "unexpected item found");
    }
    println!("rust: checked {} items in {parts} parts", items.len());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = Path::new(&args[2]);
    match args[1].as_str() {
        "write" => {
            // Merges are disabled by the read-only mode, so every iteration creates a part.
            for n in 0..PARTS {
                let tb = open(path, true);
                tb.add_items(part_items(n).iter().map(Vec::as_slice));
                tb.must_close();
            }
        }
        "merge" => {
            let tb = open(path, false);
            let start = Instant::now();
            while metrics(&tb).file_parts_count > 1 {
                assert!(start.elapsed() < Duration::from_secs(30), "parts aren't merged: {:?}", metrics(&tb));
                std::thread::sleep(Duration::from_millis(10));
            }
            println!("rust: {} file merges", metrics(&tb).file_merges_count);
        }
        "check" => check(path),
        cmd => panic!("unknown command {cmd}"),
    }
}
