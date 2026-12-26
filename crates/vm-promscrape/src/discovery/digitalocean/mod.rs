//! `lib/promscrape/discovery/digitalocean`.
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use vm_http::promauth::yaml;
use vm_http::url::Url;
use vm_protocol::promutil::Labels;
use vm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, from_json, int, opt_string, put_num, put_str, register, with_scheme};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, join_host_port};
use crate::redact::redact_url;

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.digitaloceanSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in digital ocean. This works only if digitalocean_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#digitalocean_sd_configs for details");

const DROPLETS_API_PATH: &str = "/v2/droplets";

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#digitalocean_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    settings: HttpSettings,
    port: i64,
}

struct ApiConfig {
    client: Client,
    port: i64,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Droplet {
    id: i64,
    name: String,
    status: String,
    features: Vec<String>,
    image: DropletImage,
    size_slug: String,
    networks: Networks,
    region: DropletRegion,
    tags: Vec<String>,
    vpc_uuid: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct DropletImage {
    name: String,
    slug: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct DropletRegion {
    slug: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Networks {
    v4: Vec<Network>,
    v6: Vec<Network>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Network {
    ip_address: String,
    /// `private` or `public`.
    #[serde(rename = "type")]
    r#type: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct ListDropletResponse {
    droplets: Vec<Droplet>,
    links: Links,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Links {
    pages: LinksPages,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LinksPages {
    last: String,
    next: String,
}

impl ListDropletResponse {
    fn next_url_path(&self) -> Result<String> {
        let next = &self.links.pages.next;
        if next.is_empty() {
            return Ok(String::new());
        }
        let u = Url::parse(next).map_err(|_| anyhow!("cannot parse digital ocean next url: {}", redact_url(next)))?;
        Ok(u.request_uri())
    }
}

fn parse_api_response(data: &[u8]) -> Result<ListDropletResponse> {
    from_json(data)
        .map_err(|e| anyhow!("failed parse digitalocean api response: {:?}, err: {e}", String::from_utf8_lossy(data)))
}

fn get_droplets(get_api_response: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Vec<Droplet>> {
    let mut droplets = Vec::new();
    let mut next = DROPLETS_API_PATH.to_owned();
    while !next.is_empty() {
        let data =
            get_api_response(&next).map_err(|e| anyhow!("cannot fetch data from digitalocean list api: {e:#}"))?;
        let resp = parse_api_response(&data)?;
        next = resp.next_url_path()?;
        droplets.extend(resp.droplets);
    }
    Ok(droplets)
}

fn ip_by_type<'a>(networks: &'a [Network], net_type: &str) -> &'a str {
    networks.iter().find(|n| n.r#type == net_type).map_or("", |n| &n.ip_address)
}

fn add_droplet_labels(droplets: &[Droplet], default_port: i64) -> Vec<Labels<'static>> {
    let target = |d: &Droplet| {
        let public_ipv4 = ip_by_type(&d.networks.v4, "public");
        let mut m = Labels::new(16);
        m.add("__address__", join_host_port(public_ipv4, default_port));
        m.add("__meta_digitalocean_droplet_id", d.id.to_string());
        m.add("__meta_digitalocean_droplet_name", &d.name);
        m.add("__meta_digitalocean_image", &d.image.slug);
        m.add("__meta_digitalocean_image_name", &d.image.name);
        m.add("__meta_digitalocean_private_ipv4", ip_by_type(&d.networks.v4, "private"));
        m.add("__meta_digitalocean_public_ipv4", public_ipv4);
        m.add("__meta_digitalocean_public_ipv6", ip_by_type(&d.networks.v6, "public"));
        m.add("__meta_digitalocean_region", &d.region.slug);
        m.add("__meta_digitalocean_size", &d.size_slug);
        m.add("__meta_digitalocean_status", &d.status);
        m.add("__meta_digitalocean_vpc", &d.vpc_uuid);
        if !d.features.is_empty() {
            m.add("__meta_digitalocean_features", format!(",{},", d.features.join(",")));
        }
        if !d.tags.is_empty() {
            m.add("__meta_digitalocean_tags", format!(",{},", d.tags.join(",")));
        }
        m
    };
    droplets.iter().filter(|d| !d.networks.v4.is_empty()).map(target).collect()
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "digitalocean.SDConfig", |key, v| {
            match key {
                "server" => c.server = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = int(v, key)?,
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
        let api_server = with_scheme(&self.server, "https://api.digitalocean.com", &self.settings);
        let client = self.settings.new_client(base_dir, &api_server)?;
        Ok(ApiConfig { client, port: if self.port == 0 { 80 } else { self.port } })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        let droplets = get_droplets(|path| api.client.get_api_response(path))?;
        Ok(add_droplet_labels(&droplets, api.port))
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "server", &self.server);
        self.settings.to_yaml(&mut h);
        put_num(&mut h, "port", self.port);
        finish(h)
    }
}

register!("digitalocean_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
