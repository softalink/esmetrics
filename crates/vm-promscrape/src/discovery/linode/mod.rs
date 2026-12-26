//! `lib/promscrape/discovery/linode`.
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use vm_http::promauth::yaml;
use vm_protocol::promutil::Labels;
use vm_runtime::flag;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{
    HttpSettings, finish, from_json, from_value, int, opt_string, put_num, put_str, register, with_scheme,
};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, join_host_port};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.linodeSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in Linode. This works only if linode_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#linode_sd_configs for details");

static FAILURES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_promscrape_discovery_linode_failures_total"));

const INSTANCES_PATH: &str = "/v4/linode/instances";
const IP_ADDRESSES_PATH: &str = "/v4/networking/ips";
const IPV6_RANGES_PATH: &str = "/v4/networking/ipv6/ranges";
const PAGE_SIZE: usize = 500;

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#linode_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    port: i64,
    tag_separator: String,
    region: String,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    port: i64,
    tag_separator: String,
    region: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Instance {
    id: i64,
    label: String,
    group: String,
    status: String,
    #[serde(rename = "type")]
    r#type: String,
    ipv4: Vec<String>,
    ipv6: String,
    image: String,
    region: String,
    specs: Specs,
    backups: Backups,
    hypervisor: String,
    tags: Vec<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Specs {
    disk: i64,
    memory: i64,
    vcpus: i64,
    gpus: i64,
    transfer: i64,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Backups {
    enabled: bool,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct IpAddress {
    address: String,
    public: bool,
    rdns: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Ipv6Range {
    range: String,
    prefix: i64,
    route_target: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ListResponse {
    data: Value,
    page: i64,
    pages: i64,
}

/// The items of all the pages of `api_path`.
fn list_all_pages<T: DeserializeOwned>(api: &ApiConfig, api_path: &str, what: &str) -> Result<Vec<T>> {
    let mut all = Vec::new();
    let mut page = 1;
    loop {
        let path = format!("{api_path}?page={page}&page_size={PAGE_SIZE}");
        let data = api
            .client
            .get_api_response_with_req_params(&path, &|req| {
                if !api.region.is_empty() {
                    req.headers.set("X-Filter", &format!("{{\"region\": \"{}\"}}", api.region));
                }
            })
            .map_err(|e| anyhow!("cannot query linode api {path:?}: {e:#}"))?;
        let mut resp: ListResponse = from_json(&data).map_err(|e| {
            anyhow!("cannot parse linode api response from {path:?}: {e}; data={:?}", String::from_utf8_lossy(&data))
        })?;
        if !resp.data.is_null() {
            let items: Vec<T> = from_value(&mut resp.data).map_err(|e| anyhow!("cannot parse linode {what}: {e}"))?;
            all.extend(items);
        }
        if resp.pages == 0 || page >= resp.pages {
            return Ok(all);
        }
        page += 1;
    }
}

fn add_instance_labels(
    instances: &[Instance],
    detailed_ips: &[IpAddress],
    ipv6_ranges: &[Ipv6Range],
    port: i64,
    tag_separator: &str,
) -> Vec<Labels<'static>> {
    let rdns = |ip: &IpAddress| if ip.rdns == "null" { String::new() } else { ip.rdns.clone() };
    let mut ms = Vec::with_capacity(instances.len());
    for inst in instances {
        if inst.ipv4.is_empty() {
            continue;
        }
        // Each is the address with its reverse DNS name.
        let (mut private_v4, mut public_v4, mut public_v6) = <(Option<_>, Option<_>, Option<_>)>::default();
        let mut extra_ips: Vec<&str> = Vec::new();
        let mut ranges = Vec::new();
        for ip in &inst.ipv4 {
            for d in detailed_ips.iter().filter(|d| d.address == *ip) {
                match d.public {
                    true if public_v4.is_none() => public_v4 = Some(d),
                    false if private_v4.is_none() => private_v4 = Some(d),
                    _ => extra_ips.push(&d.address),
                }
            }
        }
        if !inst.ipv6.is_empty() {
            let slaac = inst.ipv6.split('/').next().unwrap_or("");
            public_v6 = detailed_ips.iter().rfind(|d| d.address == slaac);
            let of_instance = ipv6_ranges.iter().filter(|r| r.route_target == slaac);
            ranges.extend(of_instance.map(|r| format!("{}/{}", r.range, r.prefix)));
        }
        let Some(address) = public_v4.or(private_v4) else { continue };
        let ip_of = |d: Option<&IpAddress>| d.map_or_else(String::new, |d| d.address.clone());
        let rdns_of = |d: Option<&IpAddress>| d.map_or_else(String::new, rdns);
        let mut m = Labels::new(28);
        m.add("__address__", join_host_port(&address.address, port));
        m.add("__meta_linode_instance_id", inst.id.to_string());
        m.add("__meta_linode_instance_label", &inst.label);
        m.add("__meta_linode_image", &inst.image);
        m.add("__meta_linode_private_ipv4", ip_of(private_v4));
        m.add("__meta_linode_public_ipv4", ip_of(public_v4));
        m.add("__meta_linode_public_ipv6", ip_of(public_v6));
        m.add("__meta_linode_private_ipv4_rdns", rdns_of(private_v4));
        m.add("__meta_linode_public_ipv4_rdns", rdns_of(public_v4));
        m.add("__meta_linode_public_ipv6_rdns", rdns_of(public_v6));
        m.add("__meta_linode_region", &inst.region);
        m.add("__meta_linode_type", &inst.r#type);
        m.add("__meta_linode_status", &inst.status);
        m.add("__meta_linode_group", &inst.group);
        m.add("__meta_linode_gpus", inst.specs.gpus.to_string());
        m.add("__meta_linode_hypervisor", &inst.hypervisor);
        m.add("__meta_linode_backups", if inst.backups.enabled { "enabled" } else { "disabled" });
        m.add("__meta_linode_specs_disk_bytes", (inst.specs.disk << 20).to_string());
        m.add("__meta_linode_specs_memory_bytes", (inst.specs.memory << 20).to_string());
        m.add("__meta_linode_specs_vcpus", inst.specs.vcpus.to_string());
        m.add("__meta_linode_specs_transfer_bytes", (inst.specs.transfer << 20).to_string());
        let joined = |items: &[&str]| format!("{tag_separator}{}{tag_separator}", items.join(tag_separator));
        if !inst.tags.is_empty() {
            m.add("__meta_linode_tags", joined(&inst.tags.iter().map(String::as_str).collect::<Vec<_>>()));
        }
        if !extra_ips.is_empty() {
            m.add("__meta_linode_extra_ips", joined(&extra_ips));
        }
        if !ranges.is_empty() {
            m.add("__meta_linode_ipv6_ranges", joined(&ranges.iter().map(String::as_str).collect::<Vec<_>>()));
        }
        ms.push(m);
    }
    ms
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "linode.SDConfig", |key, v| {
            match key {
                "server" => c.server = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = int(v, key)?,
                "tag_separator" => c.tag_separator = opt_string(v, key)?.unwrap_or_default(),
                "region" => c.region = opt_string(v, key)?.unwrap_or_default(),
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
        let api_server = with_scheme(&self.server, "https://api.linode.com", &self.settings);
        let client = self.settings.new_client(base_dir, &api_server)?;
        Ok(ApiConfig {
            client,
            port: if self.port == 0 { 80 } else { self.port },
            tag_separator: if self.tag_separator.is_empty() { ",".into() } else { self.tag_separator.clone() },
            region: self.region.clone(),
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        let instances = list_all_pages(api, INSTANCES_PATH, "instances")?;
        let ips = list_all_pages(api, IP_ADDRESSES_PATH, "ip addresses")?;
        let ranges = list_all_pages(api, IPV6_RANGES_PATH, "ipv6 ranges")?;
        Ok(add_instance_labels(&instances, &ips, &ranges, api.port, &api.tag_separator))
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "server", &self.server);
        put_num(&mut h, "port", self.port);
        put_str(&mut h, "tag_separator", &self.tag_separator);
        put_str(&mut h, "region", &self.region);
        self.settings.to_yaml(&mut h);
        finish(h)
    }

    fn failed(&self) {
        FAILURES.inc();
    }
}

vm_runtime::inventory::submit! {
    vm_runtime::metrics::Init(|| {
        LazyLock::force(&FAILURES);
    })
}

register!("linode_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
