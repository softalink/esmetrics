//! The mechanisms whose API client is created by the first discovery and lives until the
//! config is stopped, as most of them do.
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use parking_lot::Mutex;
use yaml_rust2::Yaml;

use super::SdConfig;
use super::common::same;
use crate::discoveryutil::{ConfigKey, ConfigMap};

pub(crate) trait Lazy: PartialEq + Any + Send + Sync {
    type Api: Send + Sync + 'static;

    fn key(&self) -> &ConfigKey;

    fn new_api(&self, base_dir: &str) -> Result<Self::Api>;

    fn labels(&self, api: &Self::Api) -> Result<Vec<Labels<'static>>>;

    /// Interrupts the requests of `api`.
    fn stop(api: &Self::Api);

    /// The masked YAML form.
    fn yaml(&self) -> Yaml;

    /// Called on each failed discovery.
    fn failed(&self) {}
}

type Api = Box<dyn Any + Send + Sync>;

/// A map per mechanism, as in Go: creating a client may talk to the server, and a slow one
/// must not block the other mechanisms.
fn configs<T: 'static>() -> Arc<ConfigMap<Api>> {
    static MAPS: LazyLock<Mutex<HashMap<TypeId, Arc<ConfigMap<Api>>>>> = LazyLock::new(Mutex::default);
    Arc::clone(MAPS.lock().entry(TypeId::of::<T>()).or_default())
}

impl<T: Lazy> SdConfig for T {
    fn get_labels(&self, base_dir: &str) -> Result<Vec<Labels<'static>>> {
        let api: Arc<Api> =
            configs::<T>().get(self.key(), || Ok(Box::new(self.new_api(base_dir)?) as Api)).map_err(|e| {
                self.failed();
                anyhow!("cannot get API config: {e:#}")
            })?;
        let api = api.downcast_ref::<T::Api>().ok_or_else(|| anyhow!("BUG: unexpected API config type"))?;
        self.labels(api).inspect_err(|_| self.failed())
    }

    fn must_stop(&self) {
        if let Some(api) = configs::<T>().delete(self.key())
            && let Some(api) = api.downcast_ref::<T::Api>()
        {
            T::stop(api);
        }
    }

    fn to_yaml(&self) -> Yaml {
        self.yaml()
    }

    fn eq_config(&self, other: &dyn SdConfig) -> bool {
        same(self, other)
    }
}
