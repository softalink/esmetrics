//! Pooled caches in front of the shared labels compressor.
//!
//! [`LabelsCompressor`] takes a process-wide lock and bumps a reference count for every label, so
//! concurrent pushes don't scale on it. Cached indexes skip that, which is valid until the next
//! cleanup: a cleanup drops the labels which weren't compressed since the previous one.
//!
//! The caches are pooled rather than thread-local, since every connection has its own thread: their
//! memory grows with the number of concurrent pushes, about 1.5 MiB plus the labels for each.
//!
//! [`LabelsCompressor`]: esm_protocol::promutil::LabelsCompressor
use std::slice;
use std::sync::LazyLock;

use esm_encoding::encoding::{marshal_var_uint64, unmarshal_var_uint64};
use esm_protocol::prompb::Label;
use esm_runtime::{cgroup, panicf};
use esm_util::pool::Pool;
use parking_lot::RwLockReadGuard;
use xxhash_rust::xxh64::xxh64;

use super::cleanup::{CLEANUP_EPOCH, LC};

/// The number of labels of a cache; a power of two.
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
struct LabelCache {
    slots: Vec<Slot>,
    tmp: Vec<u8>,
}

/// As many as Go's default of concurrent inserts.
static CACHES: LazyLock<Pool<LabelCache>> = LazyLock::new(|| Pool::new(2 * cgroup::available_cpus()));

/// Compresses the label sets of one batch. No cleanup runs while it lives.
pub(super) struct BatchCompressor {
    cache: LabelCache,
    epoch: RwLockReadGuard<'static, u64>,
}

impl BatchCompressor {
    pub fn new() -> Self {
        let cache = CACHES.get_or(|| LabelCache { slots: vec![Slot::default(); SLOTS], tmp: Vec::new() });
        Self { cache, epoch: CLEANUP_EPOCH.read() }
    }
}

impl Drop for BatchCompressor {
    fn drop(&mut self) {
        CACHES.put(std::mem::take(&mut self.cache));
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

impl BatchCompressor {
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
