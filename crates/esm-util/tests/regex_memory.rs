//! Regexps with repeated Unicode classes must not take far more memory than in Go.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use esm_util::regexutil::{PromRegex, Regex};

/// Tracks the live and the peak size of the heap.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is forwarded to `System`, only the sizes are recorded.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller upholds the contract of `dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Go 1.27.5 building `NewPromRegex(expr)`: the live heap and the peak RSS, in KiB.
const GO_0: (usize, usize) = (12_861, 53_000);
const GO_1: (usize, usize) = (28_581, 118_356);

// A single test, so nothing else allocates meanwhile.
#[test]
fn repeated_unicode_classes_take_less_memory_than_go() {
    let letters = "é".repeat(1000);
    for (expr, matching, (go_live, go_peak)) in
        [(r"0\pL{1000}", format!("0{letters}"), GO_0), (r"(\pL[^\pN]\PL){1000}", "éé1".repeat(1000), GO_1)]
    {
        let before = LIVE.load(Ordering::Relaxed);
        PEAK.store(before, Ordering::Relaxed);
        let pr = PromRegex::new(expr).unwrap();
        let r = Regex::new(expr).unwrap();
        assert!(pr.match_string(&matching), "{expr}");
        assert!(r.match_string(&matching), "{expr}");
        assert!(!pr.match_string(&matching.as_bytes()[..matching.len() - 1]), "{expr}");
        assert!(!r.match_string("0é"), "{expr}");
        let live = LIVE.load(Ordering::Relaxed) - before;
        let peak = PEAK.load(Ordering::Relaxed) - before;
        println!("{expr}: live {}KiB, peak {}KiB", live >> 10, peak >> 10);
        assert!(live >> 10 < go_live && peak >> 10 < go_peak, "{expr}: live {live} bytes, peak {peak} bytes");
    }
}
