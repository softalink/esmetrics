//! A small bounded object pool, the replacement for `sync.Pool`.
//!
//! Unlike `sync.Pool` nothing is ever released by a garbage collector, so the pool keeps at most
//! `max_items` idle objects and drops the rest.
use parking_lot::Mutex;

/// A bounded LIFO pool of idle objects.
pub struct Pool<T> {
    items: Mutex<Vec<T>>,
    max_items: usize,
}

impl<T> Pool<T> {
    /// Creates an empty pool. It allocates nothing until the first [`Pool::put`].
    pub const fn new(max_items: usize) -> Self {
        Self { items: Mutex::new(Vec::new()), max_items }
    }

    /// Returns an idle object, if any.
    pub fn get(&self) -> Option<T> {
        self.items.lock().pop()
    }

    /// Returns an idle object or creates one with `new`.
    pub fn get_or(&self, new: impl FnOnce() -> T) -> T {
        self.get().unwrap_or_else(new)
    }

    /// Stores `item` for reuse. It is dropped if the pool is full.
    pub fn put(&self, item: T) {
        let mut items = self.items.lock();
        if items.len() < self.max_items {
            items.push(item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_is_bounded() {
        let p: Pool<u32> = Pool::new(2);
        assert_eq!(p.get(), None);
        p.put(1);
        p.put(2);
        p.put(3);
        assert_eq!((p.get(), p.get(), p.get()), (Some(2), Some(1), None));
        assert_eq!(p.get_or(|| 7), 7);
    }
}
