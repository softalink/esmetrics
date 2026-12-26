//! Helpers shared by the tests, including a port of Go's `math/rand`, so the ported tests see the same input.
//!
//! `testdata/go_rand.bin` starts with `rngCooked` from `$GOROOT/src/math/rand/rng.go`.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::block_stream_reader::BlockStreamReader;
use super::block_stream_writer::BlockStreamWriter;
use super::encoding::InmemoryBlock;
use super::inmemory_part::InmemoryPart;
use super::merge::merge_block_streams;
use super::part::Part;
use super::table::{FlushCallback, Table};

const LEN: usize = 607;
const TAP: usize = 273;
const TABLES: &[u8] = include_bytes!("../../testdata/go_rand.bin");

fn seedrand(x: i32) -> i32 {
    let x = 48271 * (x % 44488) - 3399 * (x / 44488);
    if x < 0 { x + i32::MAX } else { x }
}

/// `rand.New(rand.NewSource(seed))`
pub(super) struct Rand {
    tap: usize,
    feed: usize,
    vec: Vec<i64>,
}

impl Rand {
    pub(super) fn new(seed: i64) -> Self {
        let mut x = match seed % i64::from(i32::MAX) {
            0 => 89_482_311,
            seed => seed as i32,
        };
        let mut next = || {
            x = seedrand(x);
            i64::from(x)
        };
        for _ in 0..20 {
            next();
        }
        let vec = (0..LEN)
            .map(|i| {
                let u = (next() << 40) ^ (next() << 20) ^ next();
                u ^ i64::from_le_bytes(TABLES[i * 8..][..8].try_into().unwrap())
            })
            .collect();
        Self { tap: 0, feed: LEN - TAP, vec }
    }

    pub(super) fn uint64(&mut self) -> u64 {
        self.tap = (self.tap + LEN - 1) % LEN;
        self.feed = (self.feed + LEN - 1) % LEN;
        let x = self.vec[self.feed].wrapping_add(self.vec[self.tap]);
        self.vec[self.feed] = x;
        x as u64
    }

    /// `Intn` for `n` below 2^31.
    pub(super) fn intn(&mut self, n: usize) -> usize {
        let n = u32::try_from(n).unwrap();
        assert!(n > 0 && n <= i32::MAX as u32);
        let mut int31 = || (self.uint64() << 1 >> 33) as u32;
        if n.is_power_of_two() {
            return (int31() & (n - 1)) as usize;
        }
        let max = (1u32 << 31) - 1 - (1u32 << 31) % n;
        loop {
            let v = int31();
            if v <= max {
                return (v % n) as usize;
            }
        }
    }

    /// `quick.Value` for `[]byte`.
    pub(super) fn bytes(&mut self) -> Vec<u8> {
        (0..self.intn(50)).map(|_| self.uint64() as u8).collect()
    }
}

/// Reference values come from `go run`.
#[test]
fn rand_matches_go() {
    let mut r = Rand::new(1);
    assert_eq!(r.uint64() & i64::MAX as u64, 5_577_006_791_947_779_410);
    let mut r = Rand::new(1);
    assert_eq!([r.intn(100), r.intn(100), r.intn(100), r.intn(64)], [81, 87, 47, 59]);
}

/// A temporary directory for a table. It is deleted on drop.
pub(super) struct TestDir(tempfile::TempDir);

impl TestDir {
    pub(super) fn new() -> Self {
        let parent = std::env::temp_dir().join("vm-mergeset");
        std::fs::create_dir_all(&parent).unwrap();
        Self(tempfile::tempdir_in(parent).unwrap())
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
}

pub(super) fn open_table(path: &Path, flush_callback: Option<FlushCallback>) -> Table {
    Table::must_open(path, Duration::ZERO, flush_callback, Duration::ZERO, None, Arc::default())
}

/// A flush callback which counts its calls.
pub(super) fn counting_callback() -> (Arc<AtomicU64>, FlushCallback) {
    let flushes = Arc::new(AtomicU64::new(0));
    let counter = flushes.clone();
    (flushes, Box::new(move || _ = counter.fetch_add(1, Ordering::Relaxed)))
}

/// Creates parts with a single block of random items. Returns them with all the sorted items.
pub(super) fn new_test_inmemory_parts(
    r: &mut Rand,
    blocks_count: usize,
    max_items_per_block: usize,
) -> (Vec<Part>, Vec<Vec<u8>>) {
    let mut items = Vec::new();
    let mut parts = Vec::new();
    for _ in 0..blocks_count {
        let mut ib = InmemoryBlock::default();
        for _ in 0..r.intn(max_items_per_block) + 1 {
            let item = r.bytes();
            if !ib.add(&item) {
                break;
            }
            items.push(item);
        }
        parts.push(Part::from_inmemory(InmemoryPart::from_block(&mut ib)));
    }
    items.sort_unstable();
    (parts, items)
}

/// Merges `parts` without a callback. Returns the result and the number of merged items.
pub(super) fn merge_test_parts(parts: &[Part], compress_level: i32) -> (Part, u64) {
    let mut bsrs: Vec<_> = parts.iter().map(BlockStreamReader::from_part).collect();
    let mut bsw = BlockStreamWriter::new_inmemory(compress_level);
    let items_merged = AtomicU64::new(0);
    let ph = merge_block_streams(&mut bsw, &mut bsrs, None, None, &items_merged).unwrap();
    (Part::from_inmemory(bsw.finish_inmemory(ph)), items_merged.into_inner())
}
