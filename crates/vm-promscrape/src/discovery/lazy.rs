//! The mechanisms whose API client is created by the first discovery and lives until the
//! config is stopped, as most of them do.
use std::any::Any;
use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow};
use vm_protocol::promutil::Labels;
use yaml_rust2::Yaml;

use super::SdConfig;
use super::common::{address, same};
use crate::discoveryutil::ConfigMap;

pub(crate) trait Lazy: PartialEq + Any + Send + Sync {
    type Api: Send + Sync + 'static;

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

static CONFIGS: LazyLock<ConfigMap<Api>> = LazyLock::new(ConfigMap::new);

impl<T: Lazy> SdConfig for T {
    fn get_labels(&self, base_dir: &str) -> Result<Vec<Labels<'static>>> {
        let api: Arc<Api> =
            CONFIGS.get(address(self), || Ok(Box::new(self.new_api(base_dir)?) as Api)).map_err(|e| {
                self.failed();
                anyhow!("cannot get API config: {e:#}")
            })?;
        let api = api.downcast_ref::<T::Api>().ok_or_else(|| anyhow!("BUG: unexpected API config type"))?;
        self.labels(api).inspect_err(|_| self.failed())
    }

    fn must_stop(&self) {
        if let Some(api) = CONFIGS.delete(address(self))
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
