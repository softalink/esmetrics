//! A limit on the memory used by concurrent queries (`memory_limiter.go`).
use esm_runtime::panicf;
use parking_lot::Mutex;

pub struct MemoryLimiter {
    pub max_size: u64,
    usage: Mutex<u64>,
}

impl MemoryLimiter {
    pub const fn new(max_size: u64) -> Self {
        Self { max_size, usage: Mutex::new(0) }
    }

    /// Reserves `n` bytes unless that would exceed the limit.
    pub fn get(&self, n: u64) -> bool {
        let mut usage = self.usage.lock();
        let ok = n <= self.max_size && self.max_size - n >= *usage;
        if ok {
            *usage += n;
        }
        ok
    }

    /// Returns `n` bytes reserved by [`Self::get`].
    pub fn put(&self, n: u64) {
        let mut usage = self.usage.lock();
        if n > *usage {
            panicf!("BUG: n={} cannot exceed {}", n, *usage);
        }
        *usage -= n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_limiter() {
        let ml = MemoryLimiter::new(100);
        let usage = |ml: &MemoryLimiter| *ml.usage.lock();

        // Allocate memory
        assert!(ml.get(10), "cannot get 10 out of {} bytes", ml.max_size);
        assert_eq!(usage(&ml), 10);
        assert!(ml.get(20), "cannot get 20 out of 90 bytes");
        assert_eq!(usage(&ml), 30);
        assert!(!ml.get(1000), "unexpected get for 1000 bytes");
        assert_eq!(usage(&ml), 30);
        assert!(!ml.get(71), "unexpected get for 71 bytes");
        assert_eq!(usage(&ml), 30);
        assert!(ml.get(70), "cannot get 70 bytes");
        assert_eq!(usage(&ml), 100);

        // Return memory back
        ml.put(10);
        ml.put(70);
        assert_eq!(usage(&ml), 20);
        assert!(ml.get(30), "cannot get 30 bytes");
        ml.put(50);
        assert_eq!(usage(&ml), 0);
    }
}
