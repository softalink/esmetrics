//! Benchmarks doing the same work as the ones in `gocompat/compat_test.go`.
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use vm_storage::storage::block_stream_reader::BlockStreamReader;
use vm_storage::storage::block_stream_writer::BlockStreamWriter;
use vm_storage::storage::inmemory_part::InmemoryPart;
use vm_storage::storage::merge::merge_block_streams;
use vm_storage::storage::raw_row::RawRows;
use vm_util::uint64set::Set;

use crate::alloc;
use crate::data::{BENCH_PARTS, BENCH_ROWS, bench_rows};

/// Calls `f` for 2 seconds after a warm-up. `f` returns the size of the built part.
fn measure(name: &str, samples: usize, mut f: impl FnMut(usize) -> u64) {
    (0..3).for_each(|i| _ = black_box(f(i)));
    let (allocs, bytes) = alloc::stats();
    let start = Instant::now();
    let mut n = 0;
    let mut size = 0;
    while start.elapsed() < Duration::from_secs(2) {
        size = f(n);
        n += 1;
    }
    let ns = start.elapsed().as_nanos() as f64 / (n * samples) as f64;
    let (allocs, bytes) = (alloc::stats().0 - allocs, alloc::stats().1 - bytes);
    println!(
        "{name:32} {n:6} iterations {ns:8.2} ns/sample {size:9} part-bytes {:9} B/op {:6} allocs/op",
        bytes / n as u64,
        allocs / n as u64
    );
}

pub fn run() {
    let rowss = bench_rows();
    measure("init from rows, new series", BENCH_ROWS, |i| InmemoryPart::from_rows(&rowss[i % BENCH_PARTS]).size());
    measure("init from rows, known series", BENCH_ROWS, |i| {
        let mut rows = RawRows::with_max_capacity();
        rows.extend(&rowss[i % BENCH_PARTS]);
        let mp = InmemoryPart::from_raw_rows(&mut rows);
        rows.recycle();
        mp.size()
    });

    let mps: Vec<_> = rowss.iter().map(|rows| Arc::new(InmemoryPart::from_rows(rows))).collect();
    let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
    measure("merge 15 parts", BENCH_ROWS * BENCH_PARTS, |_| {
        let mut bsrs: Vec<_> = mps.iter().map(|mp| BlockStreamReader::from_inmemory_part(Arc::clone(mp))).collect();
        let mut mp = InmemoryPart::default();
        let bsw = BlockStreamWriter::from_inmemory_part(&mut mp, -5);
        merge_block_streams(bsw, &mut bsrs, None, &Set::default(), 0, &rows_merged, &rows_deleted).unwrap();
        mp.size()
    });
}
