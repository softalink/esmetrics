//! A per-thread cache in front of the shared labels compressor.
//!
//! [`LabelsCompressor`] takes a process-wide lock and bumps a reference count for every label, so
//! concurrent pushes don't scale on it. Cached indexes skip that, which is valid until the next
//! cleanup: a cleanup drops the labels which weren't compressed since the previous one.
//!
//! [`LabelsCompressor`]: vm_protocol::promutil::LabelsCompressor
use std::slice;

use parking_lot::RwLockReadGuard;
use vm_encoding::encoding::{marshal_var_uint64, unmarshal_var_uint64};
use vm_protocol::prompb::Label;
use vm_runtime::panicf;
use xxhash_rust::xxh64::xxh64;

use super::cleanup::{CLEANUP_EPOCH, LC};

/// The number of cached labels per thread; a power of two.
const SLOTS: usize = 1 << 15;
/// Longer labels aren't cached, which bounds the memory of a cache.
const MAX_LABEL_LEN: usize = 256;

#[derive(Clone, Default)]
struct Slot {
    /// The name followed by the value.
    label: Vec<u8>,
    name_len: usize,
    /// The cleanup epoch `idx` was got at; zero for an unused slot.
    epoch: u64,
    idx: u64,
}

#[derive(Default)]
pub(super) struct LabelCache {
    /// Allocated on the first use.
    slots: Vec<Slot>,
    tmp: Vec<u8>,
}

/// Compresses the label sets of one batch. No cleanup runs while it lives.
pub(super) struct BatchCompressor<'a> {
    cache: &'a mut LabelCache,
    epoch: RwLockReadGuard<'static, u64>,
}

impl LabelCache {
    pub fn batch(&mut self) -> BatchCompressor<'_> {
        if self.slots.is_empty() {
            self.slots.resize(SLOTS, Slot::default());
        }
        BatchCompressor { cache: self, epoch: CLEANUP_EPOCH.read() }
    }
}

/// Returns the index of `label` in the shared compressor, marking it as used.
fn shared_index(tmp: &mut Vec<u8>, label: &Label) -> u64 {
    tmp.clear();
    LC.compress(tmp, slice::from_ref(label));
    // The number of labels, which is one byte here, then the index.
    let Some((idx, _)) = unmarshal_var_uint64(&tmp[1..]) else {
        panicf!("BUG: cannot unmarshal the label index");
    };
    idx
}

impl BatchCompressor<'_> {
    fn index(&mut self, label: &Label) -> u64 {
        let (name, value) = (&*label.name, &*label.value);
        if name.len() + value.len() > MAX_LABEL_LEN {
            return shared_index(&mut self.cache.tmp, label);
        }
        let epoch = *self.epoch;
        let hash = xxh64(value, xxh64(name, 0));
        let slot = &mut self.cache.slots[hash as usize % SLOTS];
        let is_hit = slot.epoch == epoch
            && slot.name_len == name.len()
            && slot.label.len() == name.len() + value.len()
            && slot.label.starts_with(name)
            && slot.label.ends_with(value);
        if !is_hit {
            slot.idx = shared_index(&mut self.cache.tmp, label);
            slot.label.clear();
            slot.label.extend_from_slice(name);
            slot.label.extend_from_slice(value);
            slot.name_len = name.len();
            slot.epoch = epoch;
        }
        slot.idx
    }

    /// Appends the same bytes as `LabelsCompressor::compress`.
    pub fn compress(&mut self, dst: &mut Vec<u8>, labels: &[Label]) {
        marshal_var_uint64(dst, labels.len() as u64);
        for label in labels {
            let idx = self.index(label);
            marshal_var_uint64(dst, idx);
        }
    }
}
