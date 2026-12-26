//! The API clients of the SD configs, created on first use and dropped with the config.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use parking_lot::Mutex;
use vm_runtime::metrics::{Counter, get_or_create_counter};

fn entries_count() -> &'static Counter {
    static COUNT: LazyLock<Arc<Counter>> =
        LazyLock::new(|| get_or_create_counter("vm_promscrape_discoveryutil_configmap_entries_count"));
    &COUNT
}

/// Where Go keys the map by the pointer to the SD config, pass its address and
/// [`delete`](Self::delete) it in `must_stop`.
pub struct ConfigMap<V> {
    map: Mutex<HashMap<usize, Arc<V>>>,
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

    /// The value for `key`, built by `new_config` if there is none.
    pub fn get(&self, key: usize, new_config: impl FnOnce() -> Result<V>) -> Result<Arc<V>> {
        let mut map = self.map.lock();
        if let Some(v) = map.get(&key) {
            return Ok(Arc::clone(v));
        }
        let v = Arc::new(new_config()?);
        map.insert(key, Arc::clone(&v));
        entries_count().inc();
        Ok(v)
    }

    /// Removes and returns the value; `None` if it was never used.
    pub fn delete(&self, key: usize) -> Option<Arc<V>> {
        let v = self.map.lock().remove(&key);
        if v.is_some() {
            entries_count().dec();
        }
        v
    }
}
