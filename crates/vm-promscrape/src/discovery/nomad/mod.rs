//! `lib/promscrape/discovery/nomad`.
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use vm_http::promauth::{Secret, yaml};
use vm_http::url::query_escape;
use vm_protocol::promutil::Labels;
use vm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, from_json, opt_bool, opt_string, put_str, register, same};
use super::consul::{env_or, get_blocking_api_response};
use super::watch::{Source, Watcher};
use crate::discoveryutil::{
    BLOCKING_CLIENT_READ_TIMEOUT, Client, ConfigKey, ConfigMap, Context, add_tags_to_labels, join_host_port,
};
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.nomadSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Nomad. This works only if nomad_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#nomad_sd_configs for details");
flag!(WAIT_TIME: Duration, "promscrape.nomad.waitTime", Duration::ZERO,
    "Wait time used by Nomad service discovery. Default value is used if not set");

/// <https://developer.hashicorp.com/nomad/api-docs>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    namespace: String,
    region: String,
    tag_separator: Option<String>,
    allow_stale: Option<bool>,
    settings: HttpSettings,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ServiceList {
    #[serde(rename = "Services")]
    services: Vec<ServiceName>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ServiceName {
    #[serde(rename = "ServiceName")]
    service_name: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Service {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "ServiceName")]
    service_name: String,
    #[serde(rename = "Namespace")]
    namespace: String,
    #[serde(rename = "NodeID")]
    node_id: String,
    #[serde(rename = "Datacenter")]
    datacenter: String,
    #[serde(rename = "JobID")]
    job_id: String,
    #[serde(rename = "AllocID")]
    alloc_id: String,
    #[serde(rename = "Tags")]
    tags: Vec<String>,
    #[serde(rename = "Address")]
    address: String,
    #[serde(rename = "Port")]
    port: i64,
}

fn parse_services(data: &[u8]) -> Result<Vec<Service>> {
    from_json(data).map_err(|e| anyhow!("cannot unmarshal Services from {:?}: {e}", String::from_utf8_lossy(data)))
}

impl Service {
    fn target_labels(&self, tag_separator: &str) -> Labels<'static> {
        let mut m = Labels::new(16);
        m.add("__address__", join_host_port(&self.address, self.port));
        m.add("__meta_nomad_address", &self.address);
        m.add("__meta_nomad_dc", &self.datacenter);
        m.add("__meta_nomad_namespace", &self.namespace);
        m.add("__meta_nomad_node_id", &self.node_id);
        m.add("__meta_nomad_service", &self.service_name);
        m.add("__meta_nomad_service_address", &self.address);
        m.add("__meta_nomad_service_alloc_id", &self.alloc_id);
        m.add("__meta_nomad_service_id", &self.id);
        m.add("__meta_nomad_service_job_id", &self.job_id);
        m.add("__meta_nomad_service_port", self.port.to_string());
        add_tags_to_labels(&mut m, &self.tags, "__meta_nomad_", tag_separator);
        m
    }
}

/// The longest wait of a blocking query.
fn max_wait_time() -> Duration {
    let mut d = BLOCKING_CLIENT_READ_TIMEOUT;
    d -= d / 16;
    d = d.min(Duration::from_secs(10 * 60));
    let wait = *WAIT_TIME.get();
    if wait > Duration::from_secs(1) && wait < d {
        d = wait;
    }
    d
}

struct Nomad {
    client: Client,
    tag_separator: String,
    query_args: String,
    interval: Duration,
}

impl Nomad {
    /// `None` if nothing changed since `index`.
    fn query(&self, ctx: &Context, path: &str, index: &mut i64) -> Result<Option<Vec<u8>>> {
        let prev = *index;
        let data = get_blocking_api_response(ctx, &self.client, path, index, max_wait_time(), "X-Nomad-Index")
            .map_err(|e| anyhow!("cannot perform blocking Nomad API request at {path:?}: {e:#}"))?;
        Ok((prev != *index).then_some(data))
    }
}

impl Source for Nomad {
    type Instances = Arc<Vec<Service>>;
    const NAME: &str = "Nomad";
    const PACKAGE: &str = "nomad";

    fn client(&self) -> &Client {
        &self.client
    }

    fn interval(&self) -> Duration {
        self.interval
    }

    fn service_names(&self, index: &mut i64) -> Result<Option<Vec<String>>> {
        let path = format!("/v1/services{}", self.query_args);
        let Some(data) = self.query(self.client.context(), &path, index)? else { return Ok(None) };
        let lists: Vec<ServiceList> = from_json(&data).map_err(|e| {
            anyhow!("cannot parse response from {path:?}: {e}; data={:?}", String::from_utf8_lossy(&data))
        })?;
        Ok(Some(lists.into_iter().flat_map(|l| l.services).map(|s| s.service_name).collect()))
    }

    fn instances(&self, ctx: &Context, service: &str, index: &mut i64) -> Result<Option<Self::Instances>> {
        let path = format!("/v1/service/{service}{}", self.query_args);
        let Some(data) = self.query(ctx, &path, index)? else { return Ok(None) };
        Ok(Some(Arc::new(parse_services(&data)?)))
    }
}

type ApiConfig = Watcher<Nomad>;

static CONFIG_MAP: LazyLock<ConfigMap<ApiConfig>> = LazyLock::new(ConfigMap::new);

fn new_api_config(sdc: &SdConfig, base_dir: &str) -> Result<ApiConfig> {
    let mut settings = sdc.settings.clone();
    let token = std::env::var("NOMAD_TOKEN").unwrap_or_default();
    if !token.is_empty() {
        if settings.http.bearer_token.is_some() {
            bail!("cannot set both NOMAD_TOKEN and bearer_token");
        }
        settings.http.bearer_token = Some(Secret(token));
    }
    let mut api_server = env_or(&sdc.server, "NOMAD_ADDR");
    if api_server.is_empty() {
        api_server = "localhost:4646".to_owned();
    }
    if !api_server.contains("://") {
        let scheme = if settings.http.tls_config.is_some() { "https" } else { "http" };
        api_server = format!("{scheme}://{api_server}");
    }
    let client = settings.new_client(base_dir, &api_server)?;
    let namespace = env_or(&sdc.namespace, "NOMAD_NAMESPACE");
    let mut region = env_or(&sdc.region, "NOMAD_REGION");
    if region.is_empty() {
        region = "global".to_owned();
    }
    // In the order of `url.Values.Encode`.
    let mut args = Vec::new();
    if !namespace.is_empty() {
        args.push(format!("namespace={}", query_escape(&namespace)));
    }
    args.push(format!("region={}", query_escape(&region)));
    if sdc.allow_stale.unwrap_or(true) {
        args.push("stale=".to_owned());
    }
    Ok(Watcher::new(Nomad {
        client,
        tag_separator: sdc.tag_separator.clone().unwrap_or_else(|| ",".to_owned()),
        query_args: format!("?{}", args.join("&")),
        interval: (*SD_CHECK_INTERVAL.get()).max(Duration::from_secs(1)) / 2,
    }))
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "nomad.SDConfig", |key, v| {
            match key {
                "server" => c.server = opt_string(v, key)?.unwrap_or_default(),
                "namespace" => c.namespace = opt_string(v, key)?.unwrap_or_default(),
                "region" => c.region = opt_string(v, key)?.unwrap_or_default(),
                "tag_separator" => c.tag_separator = opt_string(v, key)?,
                "allow_stale" => c.allow_stale = opt_bool(v, key)?,
                _ => return c.settings.set_yaml_field(key, v),
            }
            Ok(true)
        })?;
        Ok(c)
    }
}

impl super::SdConfig for SdConfig {
    fn get_labels(&self, base_dir: &str) -> Result<Vec<Labels<'static>>> {
        let cfg = CONFIG_MAP
            .get(&self.key, || new_api_config(self, base_dir))
            .map_err(|e| anyhow!("cannot get API config: {e:#}"))?;
        let services: BTreeMap<_, _> = cfg.snapshot();
        let tag_separator = &cfg.source().tag_separator;
        Ok(services.values().flat_map(|s| s.iter()).map(|s| s.target_labels(tag_separator)).collect())
    }

    fn must_stop(&self) {
        if let Some(cfg) = CONFIG_MAP.delete(&self.key) {
            cfg.stop();
        }
    }

    fn to_yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "server", &self.server);
        put_str(&mut h, "namespace", &self.namespace);
        put_str(&mut h, "region", &self.region);
        if let Some(s) = &self.tag_separator {
            put(&mut h, "tag_separator", text(s.as_str()));
        }
        if let Some(v) = self.allow_stale {
            put(&mut h, "allow_stale", plain(v));
        }
        self.settings.to_yaml(&mut h);
        finish(h)
    }

    fn eq_config(&self, other: &dyn super::SdConfig) -> bool {
        same(self, other)
    }
}

register!("nomad_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
