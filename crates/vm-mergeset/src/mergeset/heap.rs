//! `container/heap` over indexes of the elements, so big elements aren't moved.
//!
//! `less` compares the elements with the given indexes.

pub(super) fn init(heap: &mut [u32], less: impl Fn(u32, u32) -> bool) {
    for i in (0..heap.len() / 2).rev() {
        sift_down(heap, i, &less);
    }
}

/// Restores the order after the smallest element became bigger.
#[inline]
pub(super) fn fix_top(heap: &mut [u32], less: impl Fn(u32, u32) -> bool) {
    sift_down(heap, 0, &less);
}

/// Removes the smallest element.
pub(super) fn pop(heap: &mut Vec<u32>, less: impl Fn(u32, u32) -> bool) {
    if !heap.is_empty() {
        heap.swap_remove(0);
        sift_down(heap, 0, &less);
    }
}

/// The element which becomes the smallest one after the current one is removed.
#[inline]
pub(super) fn second(heap: &[u32], less: impl Fn(u32, u32) -> bool) -> Option<u32> {
    match *heap {
        [_, a, b, ..] => Some(if less(b, a) { b } else { a }),
        [_, a] => Some(a),
        _ => None,
    }
}

#[inline]
fn sift_down(heap: &mut [u32], mut i: usize, less: &impl Fn(u32, u32) -> bool) {
    loop {
        let mut child = 2 * i + 1;
        if child >= heap.len() {
            return;
        }
        if child + 1 < heap.len() && less(heap[child + 1], heap[child]) {
            child += 1;
        }
        if !less(heap[child], heap[i]) {
            return;
        }
        heap.swap(i, child);
        i = child;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pops_in_order() {
        let values = [5, 3, 8, 1, 9, 2, 7, 3, 0, 6];
        let less = |a: u32, b: u32| values[a as usize] < values[b as usize];
        let mut heap: Vec<u32> = (0..values.len() as u32).collect();
        super::init(&mut heap, less);
        let mut got = Vec::new();
        while let Some(&top) = heap.first() {
            let next = super::second(&heap, less).map(|i| values[i as usize]);
            got.push(values[top as usize]);
            super::pop(&mut heap, less);
            assert_eq!(heap.first().map(|&i| values[i as usize]), next);
        }
        let mut want = values.to_vec();
        want.sort_unstable();
        assert_eq!(got, want);
    }
}
