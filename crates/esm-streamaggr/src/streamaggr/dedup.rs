//! Deduplication of the samples of every series between two flushes.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use esm_encoding::decimal::is_stale_nan;
use esm_runtime::cgroup;
use esm_runtime::metrics::{Counter, Histogram, Set};
use parking_lot::Mutex;
use xxhash_rust::xxh64::xxh64;

use super::push::Rec;
use super::sched::run_workers;

const SHARDS: usize = 128;
/// The max number of samples passed to one call of the flush callback.
const BATCH: usize = 10_000;

#[derive(Clone, Copy)]
struct DedupSample {
    value: f64,
    timestamp: i64,
}

#[derive(Default)]
struct State {
    m: Mutex<HashMap<Box<[u8]>, DedupSample>>,
    size_bytes: AtomicU64,
    items_count: AtomicU64,
}

/// The two windows of a shard. Padded to prevent false sharing.
#[derive(Default)]
#[repr(align(128))]
struct Shard {
    blue: State,
    green: State,
}

/// Returns the timestamp and value which win out of two samples of a series.
/// See <https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#deduplication>
pub(super) fn deduplicate_samples(old_t: i64, new_t: i64, old_v: f64, new_v: f64) -> (i64, f64) {
    if new_t > old_t {
        return (new_t, new_v);
    }
    // With equal timestamps the biggest value wins
    // (https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3333), and a value which isn't a
    // staleness marker always wins (https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10196).
    if new_t == old_t && (is_stale_nan(old_v) || new_v > old_v) {
        return (new_t, new_v);
    }
    (old_t, old_v)
}

pub(super) struct DedupAggr {
    shards: Box<[Shard]>,
    pub flush_duration: Arc<Histogram>,
    pub flush_timeouts: Arc<Counter>,
    pub flush_skipped: Arc<Counter>,
    pub dropped_samples: Arc<Counter>,
}

impl DedupAggr {
    pub fn new(ms: &Set, metric_labels: &str) -> Arc<Self> {
        let counter = |name: &str| ms.new_counter(&format!("{name}{{{metric_labels}}}"));
        let da = Arc::new(Self {
            shards: (0..SHARDS).map(|_| Shard::default()).collect(),
            flush_duration: ms.new_histogram(&format!("vm_streamaggr_dedup_flush_duration_seconds{{{metric_labels}}}")),
            flush_timeouts: counter("vm_streamaggr_dedup_flush_timeouts_total"),
            flush_skipped: counter("vm_streamaggr_dedup_flush_skipped_total"),
            dropped_samples: counter("vm_streamaggr_dedup_dropped_samples_total"),
        });
        let d = Arc::clone(&da);
        ms.new_gauge(&format!("vm_streamaggr_dedup_state_size_bytes{{{metric_labels}}}"), move || {
            d.size_bytes() as f64
        });
        let d = Arc::clone(&da);
        ms.new_gauge(&format!("vm_streamaggr_dedup_state_items_count{{{metric_labels}}}"), move || {
            d.items_count() as f64
        });
        da
    }

    fn sum(&self, f: impl Fn(&State) -> &AtomicU64) -> u64 {
        self.shards.iter().map(|s| f(&s.blue).load(Ordering::Relaxed) + f(&s.green).load(Ordering::Relaxed)).sum()
    }

    pub fn size_bytes(&self) -> u64 {
        size_of::<Self>() as u64 + self.sum(|s| &s.size_bytes)
    }

    pub fn items_count(&self) -> u64 {
        self.sum(|s| &s.items_count)
    }

    pub fn push_samples(&self, recs: &[Rec], keys: &[u8], is_green: bool) {
        // Group the samples by shard, so every shard is locked once.
        let mut by_shard: Vec<(u8, u32)> = recs
            .iter()
            .enumerate()
            .map(|(i, rec)| ((xxh64(rec.key(keys), 0) % SHARDS as u64) as u8, i as u32))
            .collect();
        by_shard.sort_unstable();
        for chunk in by_shard.chunk_by(|a, b| a.0 == b.0) {
            let shard = &self.shards[usize::from(chunk[0].0)];
            let state = if is_green { &shard.green } else { &shard.blue };
            let mut dropped = 0;
            let mut m = state.m.lock();
            for &(_, i) in chunk {
                let rec = &recs[i as usize];
                let key = rec.key(keys);
                match m.get_mut(key) {
                    Some(s) => {
                        (s.timestamp, s.value) = deduplicate_samples(s.timestamp, rec.timestamp, s.value, rec.value);
                        dropped += 1;
                    }
                    None => {
                        m.insert(key.into(), DedupSample { value: rec.value, timestamp: rec.timestamp });
                        state.items_count.fetch_add(1, Ordering::Relaxed);
                        // Go's accounting: the key, its header, a pointer and the sample.
                        state.size_bytes.fetch_add(key.len() as u64 + 40, Ordering::Relaxed);
                    }
                }
            }
            drop(m);
            self.dropped_samples.add(dropped);
        }
    }

    /// Passes the deduplicated samples of the window to `f`, possibly from several threads.
    pub fn flush(&self, f: &(impl Fn(&[Rec], &[u8]) + Sync), is_green: bool) {
        let states: Vec<&State> = self
            .shards
            .iter()
            .map(|s| if is_green { &s.green } else { &s.blue })
            .filter(|s| !s.m.lock().is_empty())
            .collect();
        let next = AtomicUsize::new(0);
        run_workers(states.len().min(cgroup::available_cpus()), || {
            let mut keys = Vec::new();
            let mut recs = Vec::new();
            while let Some(state) = states.get(next.fetch_add(1, Ordering::Relaxed)) {
                flush_shard(state, f, &mut keys, &mut recs);
            }
        });
    }
}

fn flush_shard(state: &State, f: &impl Fn(&[Rec], &[u8]), keys: &mut Vec<u8>, recs: &mut Vec<Rec>) {
    let m = {
        let mut m = state.m.lock();
        let len = m.len();
        state.size_bytes.store(0, Ordering::Relaxed);
        state.items_count.store(0, Ordering::Relaxed);
        std::mem::replace(&mut *m, HashMap::with_capacity(len))
    };
    let pass = |recs: &mut Vec<Rec>, keys: &mut Vec<u8>| {
        if !recs.is_empty() {
            f(recs, keys);
            recs.clear();
            keys.clear();
        }
    };
    for (key, s) in m {
        let start = keys.len() as u32;
        keys.extend_from_slice(&key);
        recs.push(Rec { start, end: keys.len() as u32, value: s.value, timestamp: s.timestamp });
        if recs.len() >= BATCH {
            pass(recs, keys);
        }
    }
    pass(recs, keys);
}
