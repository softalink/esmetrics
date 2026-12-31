//! Benchmarks doing the same work as the ones in `gocompat/compat_test.go`.
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use esm_storage::storage::block_stream_reader::BlockStreamReader;
use esm_storage::storage::block_stream_writer::BlockStreamWriter;
use esm_storage::storage::inmemory_part::InmemoryPart;
use esm_storage::storage::merge::merge_block_streams;
use esm_storage::storage::raw_row::RawRows;
use esm_util::uint64set::Set;

use crate::alloc;
use crate::data::{BENCH_PARTS, BENCH_ROWS, MediumRows, bench_rows};

/// Returns the CPU time of the main thread in nanoseconds. Other processes affect it less than the wall time.
fn cpu_nanos() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/schedstat").expect("schedstat must be readable");
    stat.split(' ').next().and_then(|s| s.parse().ok()).expect("schedstat must start with nanoseconds")
}

/// Prints the best CPU time per sample over 4 runs of `f`, a second each. `f` returns the size of the built part.
fn measure(name: &str, samples: usize, mut f: impl FnMut(usize) -> u64) {
    (0..3).for_each(|i| _ = black_box(f(i)));
    let (allocs, bytes) = alloc::stats();
    let mut n = 0;
    let mut size = 0;
    let mut best = f64::INFINITY;
    for _ in 0..4 {
        let start = Instant::now();
        let start_cpu = cpu_nanos();
        let first = n;
        while start.elapsed() < Duration::from_secs(1) {
            size = f(n);
            n += 1;
        }
        best = best.min((cpu_nanos() - start_cpu) as f64 / ((n - first) * samples) as f64);
    }
    let (allocs, bytes) = (alloc::stats().0 - allocs, alloc::stats().1 - bytes);
    println!(
        "{name:32} {best:8.2} cpu-ns/sample {size:9} part-bytes {:9} B/op {:6} allocs/op",
        bytes / n as u64,
        allocs / n as u64
    );
}

fn measure_merge(name: &str, mps: &[Arc<InmemoryPart>], compress_level: i32) {
    let samples: u64 = mps.iter().map(|mp| mp.header().rows_count).sum();
    let (rows_merged, rows_deleted) = (AtomicU64::new(0), AtomicU64::new(0));
    measure(name, samples as usize, |_| {
        let mut bsrs: Vec<_> = mps.iter().map(|mp| BlockStreamReader::from_inmemory_part(Arc::clone(mp))).collect();
        let mut mp = InmemoryPart::default();
        let bsw = BlockStreamWriter::from_inmemory_part(&mut mp, compress_level);
        merge_block_streams(bsw, &mut bsrs, None, &Set::default(), 0, &rows_merged, &rows_deleted).unwrap();
        mp.size()
    });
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
    measure_merge("merge 15 parts", &mps, -5);

    let mut medium = MediumRows::new();
    let mps: Vec<_> =
        (0..BENCH_PARTS as i64).map(|i| Arc::new(InmemoryPart::from_rows(&medium.next_part(i)))).collect();
    measure_merge("merge 15 parts, 100 rows/block", &mps, -1);

    // What a partition does instead of the two steps above when enough buffers are full.
    let mut raw_rowss: Vec<Vec<RawRows>> = Vec::new();
    measure("15 buffers to one part", BENCH_ROWS * BENCH_PARTS, |_| {
        let mut buffers = raw_rowss.pop().unwrap_or_default();
        for rows in &rowss {
            let mut buffer = RawRows::with_max_capacity();
            buffer.extend(rows);
            buffers.push(buffer);
        }
        let mp = InmemoryPart::from_raw_rowss(&mut buffers, None);
        buffers.drain(..).for_each(RawRows::recycle);
        raw_rowss.push(buffers);
        mp.size()
    });
}
