//! Its own binary, so that no other test changes the resident set meanwhile.
use std::time::Duration;

use vm_util::bloomfilter::Limiter;

/// The resident set in bytes.
fn rss() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    statm.split_whitespace().nth(1).unwrap().parse::<usize>().unwrap() * 4096
}

/// `-storage.maxDailySeries=-1` asks for a filter of 4 GB, of which only the used pages may
/// take memory.
#[test]
fn a_new_limiter_leaves_its_pages_untouched() {
    let before = rss();
    // 200 MB of filter.
    let l = Limiter::new(100_000_000, Duration::from_secs(3600));
    assert!(l.add(1));
    let grown = rss().saturating_sub(before);
    assert!(grown < 20 << 20, "the resident set grew by {grown} bytes");
}
