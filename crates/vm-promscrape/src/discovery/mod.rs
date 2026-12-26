//! `lib/promscrape/discovery`: the registry of the service discovery mechanisms.
//!
//! A mechanism lives in its own submodule (`discovery::ec2` for Go's
//! `lib/promscrape/discovery/ec2`) and registers itself:
//!
//! ```text
//! inventory::submit! {
//!     SdProvider { key: "ec2_sd_configs", parse: |v| Ok(Arc::new(SdConfig::from_yaml(v)?)),
//!                  check_interval: || *SD_CHECK_INTERVAL.get() }
//! }
//! ```
//!
//! The `*_sd_configs` keys, their order in the marshaled config and the names of the scraper
//! groups come from [`SD_KEYS`]; a key without a provider is accepted, kept for `/config`
//! and yields no targets.
mod azure;
pub(crate) mod common;
mod consul;
mod consulagent;
mod digitalocean;
mod dns;
mod docker;
mod dockerswarm;
mod ec2;
mod eureka;
mod filter;
mod gce;
mod hetzner;
mod http;
mod kubernetes;
mod kuma;
mod lazy;
mod linode;
mod marathon;
mod nomad;
mod openstack;
mod ovhcloud;
mod puppetdb;
mod raw;
#[cfg(test)]
mod testutil;
mod vultr;
mod watch;
mod yandexcloud;

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use vm_protocol::promutil::Labels;
use yaml_rust2::Yaml;

use crate::scrapework::ScrapeWork;
use crate::yamlconv::mask_secrets;

/// The `*_sd_configs` keys handled by the registry, in the order of Go's `ScrapeConfig`.
/// `file_sd_configs` and `static_configs` are part of the core.
pub const SD_KEYS: [&str; 22] = [
    "azure_sd_configs",
    "consul_sd_configs",
    "consulagent_sd_configs",
    "digitalocean_sd_configs",
    "dns_sd_configs",
    "docker_sd_configs",
    "dockerswarm_sd_configs",
    "ec2_sd_configs",
    "eureka_sd_configs",
    "gce_sd_configs",
    "hetzner_sd_configs",
    "http_sd_configs",
    "kubernetes_sd_configs",
    "kuma_sd_configs",
    "linode_sd_configs",
    "marathon_sd_configs",
    "nomad_sd_configs",
    "openstack_sd_configs",
    "ovhcloud_sd_configs",
    "puppetdb_sd_configs",
    "vultr_sd_configs",
    "yandexcloud_sd_configs",
];

/// Turns the discovered meta labels of an object into a scrape target; `None` if it is dropped.
pub type ScrapeWorkFunc = Arc<dyn Fn(&Labels) -> Option<Arc<ScrapeWork>> + Send + Sync>;

/// One entry of a `*_sd_configs` list.
pub trait SdConfig: Any + Send + Sync {
    /// The meta labels of the discovered targets.
    fn get_labels(&self, base_dir: &str) -> Result<Vec<Labels<'static>>>;

    /// For mechanisms which build the targets themselves as objects change (Kubernetes):
    /// `Some` replaces [`get_labels`](Self::get_labels).
    fn get_scrape_work_objects(&self) -> Option<Result<Vec<Arc<ScrapeWork>>>> {
        None
    }

    /// Starts the background work, if any, before the first discovery.
    fn must_start(&self, _base_dir: &str, _new_scrape_work: &ScrapeWorkFunc) {}

    fn must_stop(&self) {}

    /// The YAML form, with the fields in Go's order. Secrets must be masked.
    fn to_yaml(&self) -> Yaml;

    /// Whether `other` is the same config, comparing secrets unmasked, so that a changed
    /// password restarts the job.
    fn eq_config(&self, other: &dyn SdConfig) -> bool;
}

/// Registers a mechanism.
pub struct SdProvider {
    /// An entry of [`SD_KEYS`].
    pub key: &'static str,
    /// Parses one list entry, rejecting unknown fields like `yaml.UnmarshalStrict`.
    pub parse: fn(&Yaml) -> Result<Arc<dyn SdConfig>>,
    /// The `-promscrape.*SDCheckInterval` flag.
    pub check_interval: fn() -> Duration,
}

inventory::collect!(SdProvider);

pub(crate) fn provider(key: &str) -> Option<&'static SdProvider> {
    inventory::iter::<SdProvider>.into_iter().find(|p| p.key == key)
}

/// An entry of a mechanism which isn't ported.
struct Unsupported {
    key: &'static str,
    raw: Yaml,
}

impl SdConfig for Unsupported {
    fn get_labels(&self, _base_dir: &str) -> Result<Vec<Labels<'static>>> {
        bail!("`{}` isn't supported yet", self.key)
    }

    fn to_yaml(&self) -> Yaml {
        let mut v = self.raw.clone();
        mask_secrets(&mut v, "");
        v
    }

    fn eq_config(&self, other: &dyn SdConfig) -> bool {
        (other as &dyn Any).downcast_ref::<Unsupported>().is_some_and(|o| o.raw == self.raw)
    }
}

/// Parses an entry of the list `SD_KEYS[kind]`.
pub(crate) fn parse(kind: usize, v: &Yaml) -> Result<Arc<dyn SdConfig>> {
    let key = SD_KEYS[kind];
    match provider(key) {
        Some(p) => (p.parse)(v),
        None => Ok(Arc::new(Unsupported { key, raw: v.clone() })),
    }
}

/// Stops what outlives the configs, at shutdown.
pub(crate) fn stop_all() {
    kubernetes::stop_all();
}
