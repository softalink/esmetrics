//! `lib/promscrape/discovery/gce`.
mod auth;
mod instance;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use vm_http::client::Request;
use vm_http::promauth::yaml;
use vm_http::url::query_escape;
use vm_protocol::promutil::Labels;
use vm_runtime::{errorf, flag, infof};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::auth::{Endpoints, TokenSource};
use self::instance::{Instance, parse_instance_list, parse_zone_list};
use super::common::{finish, int, opt_string, put_str, register};
use super::lazy::Lazy;
use super::raw::RawClient;
use crate::discoveryutil::ConfigKey;
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.gceSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in gce. This works only if gce_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#gce_sd_configs for details");

/// Go sets no timeout; a bound keeps a silent server from blocking the discovery for good.
const TIMEOUT: Duration = Duration::from_secs(60);

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#gce_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    project: String,
    /// A string or a list of strings in YAML.
    zone: Vec<String>,
    filter: String,
    port: Option<i64>,
    tag_separator: Option<String>,
}

struct ApiConfig {
    client: RawClient,
    token: TokenSource,
    /// `https://compute.googleapis.com`, but for the tests.
    compute_url: String,
    zones: Vec<String>,
    project: String,
    filter: String,
    tag_separator: String,
    port: i64,
}

fn with_query_arg(url: String, name: &str, value: &str) -> String {
    if value.is_empty() {
        return url;
    }
    let delimiter = if url.contains('?') { '&' } else { '?' };
    format!("{url}{delimiter}{}={}", query_escape(name), query_escape(value))
}

impl ApiConfig {
    fn get(&self, url: &str, filter: &str, page_token: &str) -> Result<Vec<u8>> {
        let url = with_query_arg(with_query_arg(url.to_owned(), "filter", filter), "pageToken", page_token);
        let token = self.token.token(&self.client)?;
        let mut req = Request::get(&url).map_err(|_| anyhow!("cannot parse {url:?}"))?;
        req.headers.set("Authorization", &format!("Bearer {token}"));
        let resp = self.client.send(req).map_err(|e| anyhow!("cannot query {url:?}: {e:#}"))?;
        if resp.status != 200 {
            bail!(
                "unexpected status code for {url:?}; got {}; want 200; response body: {:?}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            );
        }
        Ok(resp.body)
    }

    fn zones_of_project(&self) -> Result<Vec<String>> {
        let url = format!("{}/compute/v1/projects/{}/zones", self.compute_url, self.project);
        let mut zones = Vec::new();
        let mut page_token = String::new();
        loop {
            let data = self.get(&url, "", &page_token).map_err(|e| anyhow!("cannot obtain zones: {e:#}"))?;
            let list = parse_zone_list(&data).map_err(|e| anyhow!("cannot parse zone list from {url:?}: {e:#}"))?;
            zones.extend(list.items.into_iter().map(|z| z.name));
            if list.next_page_token.is_empty() {
                return Ok(zones);
            }
            page_token = list.next_page_token;
        }
    }

    fn instances_of_zone(&self, zone: &str) -> Result<Vec<Instance>> {
        let url = format!("{}/compute/v1/projects/{}/zones/{zone}/instances", self.compute_url, self.project);
        let mut instances = Vec::new();
        let mut page_token = String::new();
        loop {
            let data =
                self.get(&url, &self.filter, &page_token).map_err(|e| anyhow!("cannot obtain instances: {e:#}"))?;
            let list =
                parse_instance_list(&data).map_err(|e| anyhow!("cannot parse instance list from {url:?}: {e:#}"))?;
            instances.extend(list.items);
            if list.next_page_token.is_empty() {
                return Ok(instances);
            }
            page_token = list.next_page_token;
        }
    }

    /// The targets of all the zones; failed zones are skipped.
    fn instances_labels(&self) -> Vec<Labels<'static>> {
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> =
                self.zones.iter().map(|zone| (zone, s.spawn(move || self.instances_of_zone(zone)))).collect();
            handles.into_iter().map(|(zone, h)| (zone, h.join())).collect()
        });
        let mut ms = Vec::new();
        for (zone, result) in results {
            match result {
                Ok(Ok(instances)) => {
                    for i in &instances {
                        i.append_target_labels(&mut ms, &self.project, &self.tag_separator, self.port);
                    }
                }
                Ok(Err(e)) => errorf!("cannot collect instances from zone {:?}: {:#}", zone, e),
                Err(e) => std::panic::resume_unwind(e),
            }
        }
        ms
    }
}

fn parse_zone(v: &Yaml) -> Result<Vec<String>> {
    match v {
        Yaml::Array(items) => items
            .iter()
            .map(|z| yaml::string(z, "zone").map_err(|_| anyhow!("unexpected zone type detected")))
            .collect(),
        Yaml::String(_) | Yaml::Real(_) => Ok(vec![yaml::string(v, "zone")?]),
        _ => bail!("unexpected type unmarshaled for ZoneYAML"),
    }
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "gce.SDConfig", |key, v| {
            match key {
                "project" => c.project = opt_string(v, key)?.unwrap_or_default(),
                "zone" => c.zone = if v.is_null() { Vec::new() } else { parse_zone(v)? },
                "filter" => c.filter = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = if v.is_null() { None } else { Some(int(v, key)?) },
                "tag_separator" => c.tag_separator = opt_string(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    fn new_api_with(&self, endpoints: Endpoints) -> Result<ApiConfig> {
        let client = RawClient::new("vm_promscrape_discovery_gce", None, None, TIMEOUT);
        let token =
            TokenSource::find_default(&endpoints).map_err(|e| anyhow!("cannot create oauth2 client for gce: {e:#}"))?;
        let mut api = ApiConfig {
            client,
            token,
            compute_url: endpoints.compute.clone(),
            zones: self.zone.clone(),
            project: self.project.clone(),
            filter: self.filter.clone(),
            tag_separator: self.tag_separator.clone().unwrap_or_else(|| ",".to_owned()),
            port: self.port.unwrap_or(80),
        };
        if api.project.is_empty() {
            api.project = endpoints.metadata_value(&api.client, "project/project-id").map_err(|e| {
                anyhow!("cannot determine the current project; make sure `vmagent` runs inside GCE; error: {e:#}")
            })?;
            infof!("autodetected the current GCE project: {:?}", api.project);
        }
        if api.zones.is_empty() {
            let zone = endpoints.current_zone(&api.client).map_err(|e| {
                anyhow!("cannot determine the current zone; make sure `vmagent` runs inside GCE; error: {e:#}")
            })?;
            infof!("autodetected the current GCE zone: {:?}", zone);
            api.zones = vec![zone];
        } else if api.zones == ["*"] {
            api.zones = api
                .zones_of_project()
                .map_err(|e| anyhow!("cannot obtain zones for project {:?}: {e:#}", api.project))?;
            infof!("autodetected all the zones for the GCE project {:?}: {:?}", api.project, api.zones);
        }
        Ok(api)
    }
}

impl Lazy for SdConfig {
    type Api = ApiConfig;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, _base_dir: &str) -> Result<ApiConfig> {
        self.new_api_with(Endpoints::default())
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        Ok(api.instances_labels())
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "project", text(self.project.as_str()));
        put(&mut h, "zone", Yaml::Array(self.zone.iter().map(|z| text(z.as_str())).collect()));
        put_str(&mut h, "filter", &self.filter);
        if let Some(port) = self.port {
            put(&mut h, "port", plain(port));
        }
        if let Some(s) = &self.tag_separator {
            put(&mut h, "tag_separator", text(s.as_str()));
        }
        finish(h)
    }
}

register!("gce_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
