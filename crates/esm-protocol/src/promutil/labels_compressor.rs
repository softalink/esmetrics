//! Compression of label sets into the indexes of their labels.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use esm_encoding::encoding::{marshal_var_uint64, unmarshal_var_uint64};
use esm_runtime::panicf;
use parking_lot::{Mutex, RwLock};

use crate::prompb::Label;

const USED: u32 = 0;
const IDLE: u32 = 1;
const DROPPED: u32 = 2;

#[derive(Debug)]
pub(super) struct Entry {
    idx: u64,
    state: AtomicU32,
}

impl Entry {
    /// Marks the entry as used; false if it was dropped.
    pub(super) fn use_(&self) -> bool {
        loop {
            match self.state.load(Ordering::SeqCst) {
                USED => return true,
                IDLE => {
                    if self.state.compare_exchange(IDLE, USED, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        return true;
                    }
                }
                _ => return false,
            }
        }
    }
}

#[derive(Default)]
struct IdxMap {
    /// Labels by index; index 0 is unused.
    labels: Vec<Option<Label<'static>>>,
    free: Vec<u64>,
}

/// Compresses label sets. Unused labels are dropped by [`LabelsCompressor::cleanup`].
#[derive(Default)]
pub struct LabelsCompressor {
    label_to_idx: RwLock<HashMap<Label<'static>, Arc<Entry>>>,
    idx_to_label: RwLock<IdxMap>,
    entries: AtomicU64,
    items: AtomicU64,
    labels_size_bytes: AtomicU64,
    cleanup_lock: Mutex<()>,
}

const ENTRY_SIZE_BYTES: u64 = (size_of::<Label>() + size_of::<Arc<Entry>>() + size_of::<Entry>()) as u64;

fn label_size_bytes(label: &Label) -> u64 {
    (label.name.len() + label.value.len() + size_of::<Label>() + size_of::<usize>()) as u64
}

impl LabelsCompressor {
    pub fn size_bytes(&self) -> u64 {
        size_of::<Self>() as u64
            + self.labels_size_bytes.load(Ordering::Relaxed)
            + self.entries.load(Ordering::Relaxed) * ENTRY_SIZE_BYTES
    }

    pub fn items_count(&self) -> u64 {
        self.items.load(Ordering::Relaxed)
    }

    /// Drops the labels not used since the previous call.
    pub fn cleanup(&self) {
        let _guard = self.cleanup_lock.lock();
        let mut dropped = Vec::new();
        self.label_to_idx.write().retain(|label, e| {
            if e.state.compare_exchange(USED, IDLE, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                || e.state.compare_exchange(IDLE, DROPPED, Ordering::SeqCst, Ordering::SeqCst).is_err()
            {
                return true;
            }
            dropped.push((e.idx, label_size_bytes(label)));
            false
        });
        self.entries.fetch_sub(dropped.len() as u64, Ordering::Relaxed);
        self.free(dropped.iter().map(|&(idx, _)| idx));
        self.labels_size_bytes.fetch_sub(dropped.iter().map(|&(_, n)| n).sum(), Ordering::Relaxed);
    }

    fn free(&self, idxs: impl Iterator<Item = u64>) {
        let mut m = self.idx_to_label.write();
        let mut n = 0;
        for idx in idxs {
            m.labels[idx as usize] = None;
            m.free.push(idx);
            n += 1;
        }
        self.items.fetch_sub(n, Ordering::Relaxed);
    }

    pub(super) fn delete_entry(&self, label: &Label, e: &Arc<Entry>) {
        let mut map = self.label_to_idx.write();
        // The map is covariant, so it can be searched with a borrowed key.
        let map_ref: &HashMap<Label<'_>, Arc<Entry>> = &map;
        if map_ref.get(label).is_some_and(|cur| Arc::ptr_eq(cur, e)) {
            map.retain(|_, cur| !Arc::ptr_eq(cur, e));
            self.entries.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub(super) fn load_entry(&self, label: &Label) -> Option<Arc<Entry>> {
        let map = self.label_to_idx.read();
        let map: &HashMap<Label<'_>, Arc<Entry>> = &map;
        map.get(label).cloned()
    }

    fn store_label(&self, label: &Label) -> Arc<Entry> {
        let mut map = self.label_to_idx.write();
        let owned = Label::owned(&*label.name, &*label.value);
        if let Some(e) = map.get(&owned) {
            return Arc::clone(e);
        }
        let idx = {
            let mut m = self.idx_to_label.write();
            let idx = m.free.pop().unwrap_or_else(|| {
                if m.labels.is_empty() {
                    m.labels.push(None);
                }
                m.labels.push(None);
                (m.labels.len() - 1) as u64
            });
            m.labels[idx as usize] = Some(owned.clone());
            idx
        };
        self.items.fetch_add(1, Ordering::Relaxed);
        self.entries.fetch_add(1, Ordering::Relaxed);
        self.labels_size_bytes.fetch_add(label_size_bytes(&owned), Ordering::Relaxed);
        let e = Arc::new(Entry { idx, state: AtomicU32::new(USED) });
        map.insert(owned, Arc::clone(&e));
        e
    }

    fn compress_label(&self, label: &Label) -> u64 {
        loop {
            let e = self.load_entry(label).unwrap_or_else(|| self.store_label(label));
            if e.use_() {
                return e.idx;
            }
            self.delete_entry(label, &e);
        }
    }

    /// Appends the compressed form of `labels` to `dst`.
    pub fn compress(&self, dst: &mut Vec<u8>, labels: &[Label]) {
        marshal_var_uint64(dst, labels.len() as u64);
        for label in labels {
            marshal_var_uint64(dst, self.compress_label(label));
        }
    }

    /// Appends the labels compressed into `src` to `dst`.
    pub fn decompress(&self, dst: &mut Vec<Label<'static>>, src: &[u8]) {
        let Some((n, consumed)) = unmarshal_var_uint64(src) else {
            panicf!("BUG: cannot unmarshal labels length from uvarint");
        };
        let mut tail = &src[consumed..];
        let m = self.idx_to_label.read();
        for _ in 0..n {
            let Some((idx, consumed)) = unmarshal_var_uint64(tail) else {
                panicf!("BUG: cannot unmarshal label indexes");
            };
            tail = &tail[consumed..];
            match m.labels.get(idx as usize).and_then(Option::as_ref) {
                Some(label) => dst.push(label.clone()),
                None => panicf!("BUG: missing label for idx={}", idx),
            }
        }
        if !tail.is_empty() {
            panicf!("BUG: unexpected non-empty tail left: len(tail)={}", tail.len());
        }
    }
}

#[cfg(test)]
mod tests;
