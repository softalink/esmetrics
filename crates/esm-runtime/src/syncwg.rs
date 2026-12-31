//! `lib/syncwg`: a wait group whose `add` and `wait` may race.
use parking_lot::{Condvar, Mutex};

/// While [`WaitGroup::wait`] runs, calls to [`WaitGroup::add`] block.
#[derive(Default)]
pub struct WaitGroup {
    gate: Mutex<()>,
    count: Mutex<usize>,
    zero: Condvar,
}

impl WaitGroup {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `n` additional workers.
    pub fn add(&self, n: usize) {
        let _gate = self.gate.lock();
        *self.count.lock() += n;
    }

    /// Marks one worker as finished. Panics without a matching `add`.
    pub fn done(&self) {
        let mut count = self.count.lock();
        *count = count.checked_sub(1).expect("BUG: negative WaitGroup counter");
        if *count == 0 {
            self.zero.notify_all();
        }
    }

    /// Waits until all the workers call [`WaitGroup::done`].
    pub fn wait(&self) {
        let _gate = self.gate.lock();
        self.wait_zero();
    }

    /// Like [`WaitGroup::wait`], then blocks all further calls to `add` forever.
    pub fn wait_and_block(&self) {
        let gate = self.gate.lock();
        self.wait_zero();
        std::mem::forget(gate);
    }

    fn wait_zero(&self) {
        let mut count = self.count.lock();
        while *count > 0 {
            self.zero.wait(&mut count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_workers_then_blocks_add() {
        let wg = WaitGroup::new();
        wg.add(2);
        std::thread::scope(|s| {
            s.spawn(|| wg.done());
            s.spawn(|| wg.done());
            wg.wait();
        });
        wg.wait_and_block();
        assert!(wg.gate.try_lock().is_none());
    }
}
