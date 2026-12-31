//! Ignored fields must not be stored. The allocator counts the whole process, so this test
//! has its own binary.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use esm_protocol::protoparser::datadogv1::Request as V1;
use esm_protocol::protoparser::datadogv2::Request as V2;
use esm_protocol::protoparser::opentelemetry::firehose;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: defers to the system allocator, only counting the sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        PEAK.fetch_max(LIVE.fetch_add(l.size(), SeqCst) + l.size(), SeqCst);
        // SAFETY: the caller's contract is passed on.
        unsafe { System.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), SeqCst);
        // SAFETY: the caller's contract is passed on.
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn ignored_fields_use_no_memory() {
    let zeros = "0,".repeat(1 << 20);
    let check = |body: &str, parse: fn(&[u8])| {
        let before = LIVE.load(SeqCst);
        PEAK.store(before, SeqCst);
        parse(body.as_bytes());
        let used = PEAK.load(SeqCst) - before;
        assert!(used < 64 * 1024, "{used} bytes for a {} byte body", body.len());
    };
    let body = format!(r#"{{"series":[],"x":[{zeros}0]}}"#);
    check(&body, |b| std::mem::forget(V1::unmarshal(b).unwrap()));
    check(&body, |b| std::mem::forget(V2::unmarshal_json(b).unwrap()));
    check(&body, |b| std::mem::forget(firehose::process_request_body(b).unwrap()));
}
