//! `lib/promscrape/discovery/vultr`.
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use vm_http::promauth::yaml;
use vm_http::url::query_escape;
use vm_protocol::promutil::Labels;
use vm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, from_json, int, opt_string, put_str, register};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, join_host_port};
use crate::yamlconv::{plain, put};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.vultrSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Vultr. This works only if vultr_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#vultr_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#vultr_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    label: String,
    main_ip: String,
    region: String,
    firewall_group_id: String,
    hostname: String,
    port: i64,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    port: i64,
    list_query_params: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ListInstanceResponse {
    instances: Vec<Instance>,
    meta: Meta,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Instance {
    id: String,
    os: String,
    ram: i64,
    disk: i64,
    main_ip: String,
    vcpu_count: i64,
    region: String,
    server_status: String,
    allowed_bandwidth: i64,
    v6_main_ip: String,
    hostname: String,
    label: String,
    internal_ip: String,
    os_id: i64,
    features: Vec<String>,
    plan: String,
    tags: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    links: Links,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Links {
    next: String,
}

fn get_instances(client: &Client, list_query_params: &str) -> Result<Vec<Instance>> {
    let mut instances = Vec::new();
    let mut query = list_query_params.to_owned();
    loop {
        let path = format!("/v2/instances?{query}&per_page=100");
        let data =
            client.get_api_response(&path).map_err(|e| anyhow!("cannot get Vultr response from {path:?}: {e:#}"))?;
        let resp: ListInstanceResponse = from_json(&data).map_err(|e| {
            anyhow!(
                "cannot unmarshal ListInstanceResponse obtained from {path:?}: {e}; response={:?}",
                String::from_utf8_lossy(&data)
            )
        })?;
        instances.extend(resp.instances);
        if resp.meta.links.next.is_empty() {
            return Ok(instances);
        }
        query = format!("{list_query_params}&cursor={}", query_escape(&resp.meta.links.next));
    }
}

fn get_instance_labels(instances: &[Instance], port: i64) -> Vec<Labels<'static>> {
    let joined = |a: &[String]| format!(",{},", a.join(","));
    let labels = |i: &Instance| {
        let mut m = Labels::new(18);
        m.add("__address__", join_host_port(&i.main_ip, port));
        m.add("__meta_vultr_instance_allowed_bandwidth_gb", i.allowed_bandwidth.to_string());
        m.add("__meta_vultr_instance_disk_gb", i.disk.to_string());
        m.add("__meta_vultr_instance_hostname", &i.hostname);
        m.add("__meta_vultr_instance_id", &i.id);
        m.add("__meta_vultr_instance_internal_ip", &i.internal_ip);
        m.add("__meta_vultr_instance_label", &i.label);
        m.add("__meta_vultr_instance_main_ip", &i.main_ip);
        m.add("__meta_vultr_instance_main_ipv6", &i.v6_main_ip);
        m.add("__meta_vultr_instance_os", &i.os);
        m.add("__meta_vultr_instance_os_id", i.os_id.to_string());
        m.add("__meta_vultr_instance_plan", &i.plan);
        m.add("__meta_vultr_instance_region", &i.region);
        m.add("__meta_vultr_instance_ram_mb", i.ram.to_string());
        m.add("__meta_vultr_instance_server_status", &i.server_status);
        m.add("__meta_vultr_instance_vcpu_count", i.vcpu_count.to_string());
        if !i.features.is_empty() {
            m.add("__meta_vultr_instance_features", joined(&i.features));
        }
        if !i.tags.is_empty() {
            m.add("__meta_vultr_instance_tags", joined(&i.tags));
        }
        m
    };
    instances.iter().map(labels).collect()
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "vultr.SDConfig", |key, v| {
            let string = match key {
                "label" => &mut c.label,
                "main_ip" => &mut c.main_ip,
                "region" => &mut c.region,
                "firewall_group_id" => &mut c.firewall_group_id,
                "hostname" => &mut c.hostname,
                "port" => {
                    c.port = int(v, key)?;
                    return Ok(true);
                }
                _ => return c.settings.set_yaml_field(key, v),
            };
            *string = opt_string(v, key)?.unwrap_or_default();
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
        if self.settings.http.bearer_token.is_none() {
            bail!("missing `bearer_token` option");
        }
        let client = self.settings.new_client(base_dir, "https://api.vultr.com")?;
        // In the order of `url.Values.Encode`.
        let params = [
            ("firewall_group_id", &self.firewall_group_id),
            ("hostname", &self.hostname),
            ("label", &self.label),
            ("main_ip", &self.main_ip),
            ("region", &self.region),
        ];
        let params: Vec<String> =
            params.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}={}", query_escape(v))).collect();
        Ok(ApiConfig { client, port: if self.port == 0 { 80 } else { self.port }, list_query_params: params.join("&") })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        Ok(get_instance_labels(&get_instances(&api.client, &api.list_query_params)?, api.port))
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "label", &self.label);
        put_str(&mut h, "main_ip", &self.main_ip);
        put_str(&mut h, "region", &self.region);
        put_str(&mut h, "firewall_group_id", &self.firewall_group_id);
        put_str(&mut h, "hostname", &self.hostname);
        put(&mut h, "port", plain(self.port));
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("vultr_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
