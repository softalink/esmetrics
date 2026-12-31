//! Checks that hot paths do not allocate in the steady state.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use esm_encoding::decimal::{append_decimal_to_float, append_float_to_decimal};
use esm_encoding::encoding::{marshal_values, unmarshal_values};

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

// SAFETY: all the calls are forwarded to the system allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: guaranteed by the caller.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: guaranteed by the caller.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn steady_state_does_not_allocate() {
    let noise = |i: i64| (i * i * 7919 + i * 31) % 97;
    let gauge: Vec<f64> = (0..8192).map(|i| (5000 + noise(i)) as f64 / 100.0).collect();
    let periodic: Vec<f64> = (0..8192).map(|i| noise(i % 60) as f64).collect();
    let mut counter = 0;
    let counter: Vec<f64> = (0..8192)
        .map(|i| {
            counter += noise(i);
            counter as f64
        })
        .collect();

    let (mut decimals, mut bytes, mut items, mut floats) = (vec![], vec![], vec![], vec![]);
    let mut roundtrip = |src: &[f64], precision_bits| {
        decimals.clear();
        bytes.clear();
        items.clear();
        floats.clear();
        let e = append_float_to_decimal(&mut decimals, src);
        let (mt, first) = marshal_values(&mut bytes, &decimals, precision_bits);
        unmarshal_values(&mut items, &bytes, mt, first, src.len()).unwrap();
        append_decimal_to_float(&mut floats, &items, e);
        assert!(precision_bits < 64 || floats == src);
    };
    let mut run_all = || {
        for src in [&gauge, &periodic, &counter] {
            roundtrip(src, 64);
            roundtrip(src, 8);
        }
    };
    run_all();
    let before = ALLOCATIONS.get();
    run_all();
    assert_eq!(ALLOCATIONS.get(), before);
}
