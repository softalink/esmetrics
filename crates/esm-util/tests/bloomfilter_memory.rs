//! Its own binary, so that no other test changes the resident set meanwhile.
use std::time::Duration;

use esm_testutil::process::resident_memory;
use esm_util::bloomfilter::Limiter;

/// `-storage.maxDailySeries=-1` asks for a filter of 4 GB, of which only the used pages may
/// take memory.
#[test]
fn a_new_limiter_leaves_its_pages_untouched() {
    let before = resident_memory();
    // 200 MB of filter.
    let l = Limiter::new(100_000_000, Duration::from_secs(3600));
    assert!(l.add(1));
    let grown = resident_memory().saturating_sub(before);
    assert!(grown < 20 << 20, "the resident set grew by {grown} bytes");
}
