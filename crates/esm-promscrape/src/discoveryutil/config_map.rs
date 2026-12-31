//! The API clients of the SD configs, created on first use and dropped with the config.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use anyhow::{Result, bail};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use parking_lot::Mutex;

fn entries_count() -> &'static Counter {
    static COUNT: LazyLock<Arc<Counter>> =
        LazyLock::new(|| get_or_create_counter("vm_promscrape_discoveryutil_configmap_entries_count"));
    &COUNT
}

// Go registers the counter when the package is initialized.
esm_runtime::inventory::submit! {
    esm_runtime::metrics::Init(|| {
        entries_count();
    })
}

/// The key of an SD config in a [`ConfigMap`], where Go uses the pointer to the config.
/// Unlike an address, it is never reused.
#[derive(Debug)]
pub struct ConfigKey {
    id: u64,
    deleted: AtomicBool,
}

impl Default for ConfigKey {
    fn default() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), deleted: AtomicBool::new(false) }
    }
}

/// A copy of a config is another config.
impl Clone for ConfigKey {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Doesn't take part in the comparison of configs.
impl PartialEq for ConfigKey {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The API clients of SD configs. A config must [`delete`](Self::delete) its entry in
/// `must_stop`.
pub struct ConfigMap<V> {
    map: Mutex<HashMap<u64, Arc<V>>>,
}

impl<V> Default for ConfigMap<V> {
    fn default() -> Self {
        Self { map: Mutex::new(HashMap::new()) }
    }
}

impl<V> ConfigMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    /// The value for `key`, built by `new_config` if there is none. A deleted key gets no
    /// new value, as nothing would delete it again.
    pub fn get(&self, key: &ConfigKey, new_config: impl FnOnce() -> Result<V>) -> Result<Arc<V>> {
        let mut map = self.map.lock();
        if let Some(v) = map.get(&key.id) {
            return Ok(Arc::clone(v));
        }
        if key.deleted.load(Ordering::Relaxed) {
            bail!("context canceled");
        }
        let v = Arc::new(new_config()?);
        map.insert(key.id, Arc::clone(&v));
        entries_count().inc();
        Ok(v)
    }

    /// Removes and returns the value; `None` if it was never used.
    pub fn delete(&self, key: &ConfigKey) -> Option<Arc<V>> {
        let mut map = self.map.lock();
        key.deleted.store(true, Ordering::Relaxed);
        let v = map.remove(&key.id);
        if v.is_some() {
            entries_count().dec();
        }
        v
    }
}
