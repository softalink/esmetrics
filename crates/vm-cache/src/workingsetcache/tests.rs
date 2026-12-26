use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::watchers::Schedule;
use super::{Cache, MODE_SPLIT, MODE_SWITCHING, Shared};

/// Runs `rotate` while the reset of the old previous cache is stuck, and checks that the cache
/// stays usable meanwhile.
fn check_usable_during(c: &Cache, rotate: fn(&Shared, &mut Schedule)) {
    // Also keeps the background watcher away.
    let mut schedule = c.shared.schedule.lock();
    c.set(b"key", b"value");
    let (_, old_prev) = c.generations();
    std::thread::scope(|s| {
        let blocker = old_prev.block_reset();
        let schedule = &mut *schedule;
        s.spawn(move || rotate(&c.shared, schedule));
        let start = Instant::now();
        while !old_prev.is_reset_blocked() {
            assert!(start.elapsed() < Duration::from_secs(10), "the previous cache isn't reset");
            std::thread::yield_now();
        }
        let (done, result) = mpsc::channel();
        s.spawn(move || {
            let mut v = Vec::new();
            c.get(&mut v, b"key");
            c.set(b"other", b"x");
            done.send((v, c.has(b"other"))).unwrap();
        });
        let result = result.recv_timeout(Duration::from_secs(5));
        drop(blocker);
        assert_eq!(result.expect("the cache is blocked by the reset"), (b"value".to_vec(), true));
    });
}

#[test]
fn reads_are_not_blocked_by_the_expiration_rotation() {
    let c = Cache::new(64 << 20);
    let (curr, prev) = c.generations();
    check_usable_during(&c, |shared, _| shared.expire());
    let (new_curr, new_prev) = c.generations();
    assert!(Arc::ptr_eq(&new_curr, &prev) && Arc::ptr_eq(&new_prev, &curr));
    assert_eq!(c.mode(), MODE_SPLIT);
}

#[test]
fn reads_are_not_blocked_by_the_switch_to_whole_mode() {
    let c = Cache::new(64 << 20);
    // Every bucket has a single chunk, so this fills the current cache.
    for i in 0..20_000u32 {
        c.set(&i.to_le_bytes(), b"v");
    }
    let (curr, _) = c.generations();
    check_usable_during(&c, |shared, schedule| shared.watch_size(schedule));
    let (_, new_prev) = c.generations();
    assert!(Arc::ptr_eq(&new_prev, &curr));
    assert_eq!(c.mode(), MODE_SWITCHING);
}
