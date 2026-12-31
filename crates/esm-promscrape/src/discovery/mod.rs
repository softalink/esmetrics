//! `lib/promscrape/discovery`: the service discovery mechanisms and their registry.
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
//! groups come from [`SD_KEYS`].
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
pub(crate) mod kubernetes;
mod kuma;
mod lazy;
#[cfg(test)]
mod leak_tests;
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
use esm_protocol::promutil::Labels;
use yaml_rust2::Yaml;

use crate::scrapework::ScrapeWork;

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

/// Parses an entry of the list `key`, one of [`SD_KEYS`], ignoring its unknown fields. For users of the service
/// discovery without a scrape config.
pub fn parse_config(key: &str, v: &Yaml) -> Result<Arc<dyn SdConfig>> {
    let Some(kind) = SD_KEYS.iter().position(|k| *k == key) else { bail!("unknown service discovery `{key}`") };
    parse(kind, v, false)
}

/// The value of the `-promscrape.*SDCheckInterval` flag for the list `key`.
pub fn check_interval(key: &str) -> Option<Duration> {
    provider(key).map(|p| (p.check_interval)())
}

pub(crate) fn provider(key: &str) -> Option<&'static SdProvider> {
    inventory::iter::<SdProvider>.into_iter().find(|p| p.key == key)
}

/// Parses an entry of the list `SD_KEYS[kind]`. Unless `strict`, its unknown fields are
/// ignored.
pub(crate) fn parse(kind: usize, v: &Yaml, strict: bool) -> Result<Arc<dyn SdConfig>> {
    let key = SD_KEYS[kind];
    let Some(p) = provider(key) else { bail!("BUG: there is no provider of `{key}`") };
    let mut v = v.clone();
    loop {
        let e = match (p.parse)(&v) {
            Ok(c) => return Ok(c),
            Err(e) => e,
        };
        // The parsers are strict: drop the field they reject and try again.
        let dropped = !strict && drop_unknown_field(&mut v, &format!("{e:#}"));
        if !dropped {
            return Err(e);
        }
    }
}

/// Removes the field of `v` which `error` reports as unknown; false if there is none.
fn drop_unknown_field(v: &mut Yaml, error: &str) -> bool {
    let name = error.split_once("yaml: field ").and_then(|(_, rest)| rest.split_once(" not found in type "));
    let (Some((name, _)), Yaml::Hash(h)) = (name, v) else { return false };
    let key = h.keys().find(|k| k.as_str() == Some(name) || matches!(k, Yaml::Real(s) if s == name)).cloned();
    key.and_then(|k| h.remove(&k)).is_some()
}

/// Stops what outlives the configs, at shutdown.
pub(crate) fn stop_all() {
    kubernetes::stop_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sd_key_has_a_provider() {
        for key in SD_KEYS {
            assert!(provider(key).is_some(), "no provider of {key}");
        }
        assert_eq!(inventory::iter::<SdProvider>.into_iter().count(), SD_KEYS.len());
    }

    #[test]
    fn auth_config_errors_hide_secrets() {
        let noop: ScrapeWorkFunc = Arc::new(|_| None);
        for (kind, key) in SD_KEYS.iter().enumerate() {
            let base = match *key {
                "http_sd_configs" => "url: http://127.0.0.1:1\n",
                "kubernetes_sd_configs" => "role: pod\napi_server: http://127.0.0.1:1\n",
                "digitalocean_sd_configs" => "server: 127.0.0.1:1\n",
                _ => continue,
            };
            for auth in ["bearer_token: SEKRET\nbearer_token_file: /x\n", "headers: ['SEKRET']\n"] {
                let v = esm_http::promauth::yaml::parse(&format!("{base}{auth}")).unwrap();
                let sdc = parse(kind, &v, true).unwrap();
                sdc.must_start(".", &noop);
                let err = match sdc.get_scrape_work_objects() {
                    Some(res) => res.err(),
                    None => sdc.get_labels(".").err(),
                };
                sdc.must_stop();
                let err = format!("{:#}", err.expect("the auth config is invalid"));
                assert!(!err.contains("SEKRET"), "{key}: {err}");
            }
        }
    }

    #[test]
    fn non_strict_parsing_ignores_unknown_fields() {
        let kind = SD_KEYS.iter().position(|k| *k == "http_sd_configs").unwrap();
        let v = esm_http::promauth::yaml::parse("url: http://a\nfoo: 1\nbar: 2\n").unwrap();
        assert!(parse(kind, &v, true).is_err());
        assert!(parse(kind, &v, false).is_ok());
    }
}
