//! The load path of the benchmark mustn't allocate per line or per field.
mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use support::post;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: forwards to the system allocator; the counter doesn't allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` comes from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        // SAFETY: the caller upholds the contract of `realloc`.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Lines like the ones of the TSBS cpu-only data.
fn body(lines: usize) -> Vec<u8> {
    let mut body = String::new();
    for i in 0..lines {
        body += &format!("cpu,hostname=host_{},region=eu-central-1,datacenter=eu-central-1a,rack=6 ", i % 100);
        body += "usage_user=58i,usage_system=2i,usage_idle=24i,usage_nice=61i,usage_iowait=22i,usage_irq=63i ";
        body += "1798000000000000000\n";
    }
    body.into_bytes()
}

/// The allocations of the request thread for a body of `lines`.
fn count(lines: usize) -> usize {
    let body = body(lines);
    let before = ALLOCATIONS.get();
    let res = post("/write", body);
    let n = ALLOCATIONS.get() - before;
    assert_eq!(res.status, 204, "{}", res.body);
    n
}

#[test]
fn allocations() {
    let _dir = support::start(&[], Default::default());
    // Register the series and fill the pools.
    for _ in 0..3 {
        count(3000);
    }
    let small = count(300);
    let big = count(3000);
    // 2700 more lines with 16200 more fields. What grows is logarithmic or per block of rows.
    println!("allocations: {small} for 300 lines, {big} for 3000 lines");
    assert!(big < small + 100, "{small} allocations for 300 lines, {big} for 3000 lines");
    support::stop();
}
