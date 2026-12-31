//! A min-heap of cache entries by their last access time with removal of arbitrary entries.
//! The sifting is the same as in Go's `container/heap`.

struct Slot<T> {
    last_access_time: u64,
    heap_idx: usize,
    item: T,
}

pub(crate) struct AccessHeap<T> {
    slots: Vec<Option<Slot<T>>>,
    free: Vec<usize>,
    heap: Vec<usize>,
}

impl<T> Default for AccessHeap<T> {
    fn default() -> Self {
        Self { slots: Vec::new(), free: Vec::new(), heap: Vec::new() }
    }
}

impl<T> AccessHeap<T> {
    fn slot(&self, id: usize) -> &Slot<T> {
        self.slots[id].as_ref().expect("a live entry id")
    }

    fn slot_mut(&mut self, id: usize) -> &mut Slot<T> {
        self.slots[id].as_mut().expect("a live entry id")
    }

    fn less(&self, i: usize, j: usize) -> bool {
        self.slot(self.heap[i]).last_access_time < self.slot(self.heap[j]).last_access_time
    }

    fn swap(&mut self, i: usize, j: usize) {
        self.heap.swap(i, j);
        let (a, b) = (self.heap[i], self.heap[j]);
        self.slot_mut(a).heap_idx = i;
        self.slot_mut(b).heap_idx = j;
    }

    fn up(&mut self, mut j: usize) {
        while j > 0 {
            let i = (j - 1) / 2;
            if !self.less(j, i) {
                break;
            }
            self.swap(i, j);
            j = i;
        }
    }

    /// Returns true if the item at `i0` moved.
    fn down(&mut self, i0: usize) -> bool {
        let n = self.heap.len();
        let mut i = i0;
        loop {
            let mut j = 2 * i + 1;
            if j >= n {
                break;
            }
            if j + 1 < n && self.less(j + 1, j) {
                j += 1;
            }
            if !self.less(j, i) {
                break;
            }
            self.swap(i, j);
            i = j;
        }
        i > i0
    }

    fn fix(&mut self, i: usize) {
        if !self.down(i) {
            self.up(i);
        }
    }

    /// Adds `item` and returns its id.
    pub(crate) fn push(&mut self, last_access_time: u64, item: T) -> usize {
        let heap_idx = self.heap.len();
        let slot = Some(Slot { last_access_time, heap_idx, item });
        let id = match self.free.pop() {
            Some(id) => {
                self.slots[id] = slot;
                id
            }
            None => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
        };
        self.heap.push(id);
        self.up(heap_idx);
        id
    }

    /// Updates the access time of `id` and returns its item.
    pub(crate) fn touch(&mut self, id: usize, now: u64) -> &T {
        if self.slot(id).last_access_time != now {
            self.slot_mut(id).last_access_time = now;
            self.fix(self.slot(id).heap_idx);
        }
        &self.slot(id).item
    }

    /// The id and the access time of the least recently used entry.
    pub(crate) fn peek(&self) -> Option<(usize, u64)> {
        self.heap.first().map(|&id| (id, self.slot(id).last_access_time))
    }

    pub(crate) fn remove(&mut self, id: usize) -> T {
        let i = self.slot(id).heap_idx;
        let last = self.heap.len() - 1;
        if i != last {
            self.swap(i, last);
        }
        self.heap.pop();
        if i != last {
            self.fix(i);
        }
        self.free.push(id);
        self.slots[id].take().expect("a live entry id").item
    }
}

#[cfg(test)]
mod tests {
    use super::AccessHeap;

    #[test]
    fn evicts_in_access_order() {
        let mut h = AccessHeap::default();
        let ids: Vec<usize> = (0..100u64).map(|i| h.push(i, i)).collect();
        for &i in ids.iter().step_by(3) {
            h.touch(i, 1000 + i as u64);
        }
        for &i in ids.iter().skip(1).step_by(7) {
            h.remove(i);
        }
        let mut last = 0;
        while let Some((id, t)) = h.peek() {
            assert!(t >= last);
            last = t;
            h.remove(id);
        }
    }
}
