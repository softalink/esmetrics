//! The aggregation state of all the output series of one aggregator.
use std::borrow::Borrow;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use esm_encoding::encoding::unmarshal_var_uint64;
use esm_runtime::metrics::Counter;
use esm_runtime::panicf;
use parking_lot::{Mutex, RwLock};
use xxhash_rust::xxh64::xxh64;

use super::flush::FlushCtx;
use super::push::Rec;
use super::values::{Output, Shared, Value};

const SHARDS: usize = 32;

struct State {
    /// The state per output of the current window, or of the blue one with shared state.
    blue: Box<[Value]>,
    /// The green window; empty unless the windows share a part of the state.
    green: Box<[Value]>,
    /// The state per output surviving the flushes.
    shared: Box<[Shared]>,
    /// Negative once the entry is deleted.
    delete_deadline: i64,
}

struct Group {
    /// The compressed labels of the output series.
    key: Box<[u8]>,
    state: Mutex<State>,
}

struct Entry(Arc<Group>);

impl Borrow<[u8]> for Entry {
    fn borrow(&self) -> &[u8] {
        &self.0.key
    }
}

impl Hash for Entry {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.key.hash(h);
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.0.key == other.0.key
    }
}

impl Eq for Entry {}

pub(super) struct AggrOutputs {
    shards: [RwLock<HashSet<Entry>>; SHARDS],
    /// Whether the two aggregation windows share a part of the state.
    use_shared_state: bool,
    /// Whether the input series are identified by their labels which aren't in the output.
    /// With deduplication they are identified by the whole key.
    use_input_key: bool,
    outputs: Box<[Output]>,
    pub output_samples: Arc<Counter>,
}

fn shard_of(key: &[u8]) -> usize {
    (xxh64(key, 0) % SHARDS as u64) as usize
}

/// Splits a key into the output key and the input key.
fn split_key(key: &[u8]) -> (&[u8], &[u8]) {
    let Some((len, n)) = unmarshal_var_uint64(key) else {
        panicf!("BUG: cannot unmarshal outputKeyLen from uvarint");
    };
    key[n..].split_at(len as usize)
}

impl AggrOutputs {
    pub fn new(
        outputs: Vec<Output>,
        use_shared_state: bool,
        use_input_key: bool,
        output_samples: Arc<Counter>,
    ) -> Self {
        Self {
            shards: std::array::from_fn(|_| Default::default()),
            use_shared_state,
            use_input_key,
            outputs: outputs.into(),
            output_samples,
        }
    }

    fn new_group(&self, key: &[u8]) -> Arc<Group> {
        let values = || self.outputs.iter().map(Output::new_value).collect::<Box<[_]>>();
        Arc::new(Group {
            key: key.into(),
            state: Mutex::new(State {
                blue: values(),
                green: if self.use_shared_state { values() } else { Box::default() },
                shared: self.outputs.iter().map(Output::new_shared).collect(),
                delete_deadline: 0,
            }),
        })
    }

    fn get_or_create(&self, key: &[u8]) -> Arc<Group> {
        let shard = &self.shards[shard_of(key)];
        if let Some(e) = shard.read().get(key) {
            return Arc::clone(&e.0);
        }
        let mut shard = shard.write();
        if let Some(e) = shard.get(key) {
            return Arc::clone(&e.0);
        }
        let group = self.new_group(key);
        shard.insert(Entry(Arc::clone(&group)));
        group
    }

    fn remove(&self, group: &Arc<Group>) {
        let mut shard = self.shards[shard_of(&group.key)].write();
        if shard.get(&*group.key).is_some_and(|e| Arc::ptr_eq(&e.0, group)) {
            shard.remove(&*group.key);
        }
    }

    pub fn push_samples(&self, recs: &[Rec], keys: &[u8], delete_deadline: i64, is_green: bool) {
        // The samples of one series are adjacent and point at the same key.
        let mut last: Option<((u32, u32), Arc<Group>)> = None;
        for rec in recs {
            let key = rec.key(keys);
            let (output_key, input_key) = split_key(key);
            let input_key = if self.use_input_key { input_key } else { key };
            loop {
                let group = match &last {
                    Some((range, group)) if *range == (rec.start, rec.end) => group,
                    _ => &last.insert(((rec.start, rec.end), self.get_or_create(output_key))).1,
                };
                let mut st = group.state.lock();
                if st.delete_deadline >= 0 {
                    let State { blue, green, shared, .. } = &mut *st;
                    let (values, window) = if is_green { (green, 1) } else { (blue, 0) };
                    for ((value, shared), output) in values.iter_mut().zip(shared).zip(&self.outputs) {
                        value.push(shared, output, window, rec, input_key, delete_deadline);
                    }
                    st.delete_deadline = delete_deadline;
                    break;
                }
                // The entry has been deleted by a concurrent flush: get a new one.
                drop(st);
                self.remove(group);
                last = None;
            }
        }
    }

    pub fn flush_state(&self, ctx: &mut FlushCtx) {
        let mut groups = Vec::new();
        for shard in &self.shards {
            groups.extend(shard.read().iter().map(|e| Arc::clone(&e.0)));
        }
        for group in groups {
            let mut st = group.state.lock();
            if ctx.flush_timestamp > st.delete_deadline {
                // The entry is stale.
                st.delete_deadline = -1;
                drop(st);
                self.remove(&group);
                continue;
            }
            let State { blue, green, shared, .. } = &mut *st;
            let window = usize::from(ctx.is_green);
            let values = if ctx.is_green && !green.is_empty() { green } else { blue };
            for ((value, shared), output) in values.iter_mut().zip(shared).zip(&self.outputs) {
                value.flush(shared, output, window, ctx, &group.key);
            }
            drop(st);
            if ctx.is_last {
                self.remove(&group);
            }
            ctx.flush_full_batch();
        }
    }
}
