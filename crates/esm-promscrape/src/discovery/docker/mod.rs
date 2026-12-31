//! `lib/promscrape/discovery/docker`.
mod container;
mod network;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_http::promauth::yaml;
use esm_http::url::query_escape;
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::container::{add_containers_labels, parse_containers};
use self::network::{network_labels_by_id, parse_networks};
use super::common::{HttpSettings, finish, int, opt_bool, opt_string, put_num, put_str, register};
use super::filter::{Filter, parse_filters, put_filters};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey};
use crate::redact::redact_url;
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.dockerSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in docker. This works only if docker_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#docker_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#docker_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    host: String,
    port: i64,
    filters: Vec<Filter>,
    host_networking_host: String,
    match_first_network: Option<bool>,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    port: i64,
    host_networking_host: String,
    match_first_network: bool,
    filters_query_arg: String,
}

impl ApiConfig {
    fn get_api_response(&self, path: &str) -> Result<Vec<u8>> {
        if self.filters_query_arg.is_empty() {
            return self.client.get_api_response(path);
        }
        let separator = if path.contains('?') { '&' } else { '?' };
        self.client.get_api_response(&format!("{path}{separator}filters={}", self.filters_query_arg))
    }
}

/// The values of each filter as a JSON set.
fn get_filters_query_arg(filters: &[Filter]) -> String {
    if filters.is_empty() {
        return String::new();
    }
    let mut m: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for f in filters {
        m.entry(&f.name).or_default().extend(f.values.iter().map(String::as_str));
    }
    let set = |values: BTreeSet<&str>| values.into_iter().map(|v| (v.to_owned(), true.into())).collect();
    let m: serde_json::Map<String, serde_json::Value> =
        m.into_iter().map(|(k, v)| (k.to_owned(), serde_json::Value::Object(set(v)))).collect();
    query_escape(&serde_json::Value::Object(m).to_string())
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "docker.SDConfig", |key, v| {
            match key {
                "host" => c.host = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = int(v, key)?,
                "filters" => c.filters = parse_filters(v)?,
                "host_networking_host" => c.host_networking_host = opt_string(v, key)?.unwrap_or_default(),
                "match_first_network" => c.match_first_network = opt_bool(v, key)?,
                _ => return c.settings.set_yaml_field(key, v),
            }
            Ok(true)
        })?;
        Ok(c)
    }
}

impl Lazy for SdConfig {
    type Api = ApiConfig;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, base_dir: &str) -> Result<ApiConfig> {
        let client = self.settings.new_client(base_dir, &self.host)?;
        let host = &self.host_networking_host;
        Ok(ApiConfig {
            client,
            port: if self.port == 0 { 80 } else { self.port },
            host_networking_host: if host.is_empty() { "localhost".into() } else { host.clone() },
            match_first_network: self.match_first_network.unwrap_or(true),
            filters_query_arg: get_filters_query_arg(&self.filters),
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        let resp = api
            .get_api_response("/networks")
            .map_err(|e| anyhow!("cannot query dockerswarm api for networks: {e:#}"))?;
        let networks = network_labels_by_id(&parse_networks(&resp)?);
        let resp = api
            .get_api_response("/containers/json")
            .map_err(|e| anyhow!("cannot query dockerd api for containers: {e:#}"))?;
        let containers = parse_containers(&resp)?;
        Ok(add_containers_labels(&containers, &networks, api.port, &api.host_networking_host, api.match_first_network))
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "host", text(redact_url(&self.host)));
        put_num(&mut h, "port", self.port);
        put_filters(&mut h, &self.filters);
        put_str(&mut h, "host_networking_host", &self.host_networking_host);
        put(&mut h, "match_first_network", self.match_first_network.map_or(Yaml::Null, plain));
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("docker_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
