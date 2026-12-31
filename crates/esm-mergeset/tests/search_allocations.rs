//! Searching must not allocate per item. The allocation counter is process-wide, so this is a separate binary.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use esm_mergeset::{Table, TableSearch};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: all the calls are forwarded to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was allocated by `System` with the same layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn warm_search_does_not_allocate() {
    const PARTS: usize = 3;
    const ITEMS_PER_PART: usize = 30_000;
    let parent = std::env::temp_dir().join("vm-mergeset");
    std::fs::create_dir_all(&parent).unwrap();
    let dir = tempfile::tempdir_in(parent).unwrap();
    let hour = Duration::from_secs(3600);
    let tb = Table::must_open(dir.path().join("table"), hour, None, hour, None, Arc::default());
    for part in 0..PARTS {
        let items: Vec<_> = (0..ITEMS_PER_PART).map(|i| format!("item {:08}", i * PARTS + part)).collect();
        tb.add_items(items.iter().map(String::as_bytes));
        tb.debug_flush();
    }

    let mut ts = TableSearch::default();
    let mut scan = || {
        ts.init(&tb, false);
        let mut n = 0;
        ts.seek(b"item");
        while ts.next_item().unwrap() {
            n += 1;
        }
        for key in [&b"item 00000000"[..], b"item 00012345", b"item 00080000", b"item 00000007"] {
            assert!(ts.first_item_with_prefix(key).unwrap());
            assert_eq!(ts.item(), key);
        }
        ts.must_close();
        n
    };
    // Blocks are cached after a few misses.
    (0..5).for_each(|_| _ = scan());
    let before = ALLOCATIONS.get();
    assert_eq!(scan(), PARTS * ITEMS_PER_PART);
    assert_eq!(ALLOCATIONS.get() - before, 0, "unexpected allocations during the search");
}
