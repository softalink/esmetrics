//! `lib/promscrape/discovery/puppetdb`.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::promauth::yaml;
use esm_http::url::Url;
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use esm_runtime::gofmt::format_g;
use serde::Deserialize;
use serde_json::{Map, Value};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, from_json, int, opt_bool, opt_string, register};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, join_host_port, sanitize_label_name};
use crate::redact::redact_url;
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.puppetdbSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in PuppetDB API. This works only if puppetdb_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#puppetdb_sd_configs for details");

const SEPARATOR: &str = ",";

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#puppetdb_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    url: String,
    query: String,
    include_parameters: bool,
    port: i64,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    query: String,
    include_parameters: bool,
    port: i64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Resource {
    certname: String,
    resource: String,
    #[serde(rename = "type")]
    r#type: String,
    title: String,
    exported: bool,
    tags: Vec<String>,
    file: String,
    environment: String,
    parameters: Map<String, Value>,
}

/// The text of a scalar parameter; empty for the others.
fn scalar_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map_or_else(String::new, format_g),
        _ => String::new(),
    }
}

fn add_parameters(parameters: &Map<String, Value>, prefix: &str, m: &mut Labels) {
    for (k, v) in parameters {
        let value = match v {
            Value::Array(items) if items.is_empty() => continue,
            Value::Array(items) => items.iter().map(scalar_value).collect::<Vec<_>>().join(SEPARATOR),
            Value::Object(sub) => {
                add_parameters(sub, &format!("{prefix}{}", sanitize_label_name(&format!("{k}_"))), m);
                continue;
            }
            v => scalar_value(v),
        };
        if !value.is_empty() {
            m.add(format!("{prefix}{}", sanitize_label_name(k)), value);
        }
    }
}

fn resource_labels(res: &Resource, api: &ApiConfig) -> Labels<'static> {
    let mut m = Labels::new(18);
    m.add("__address__", join_host_port(&res.certname, api.port));
    m.add("__meta_puppetdb_certname", &res.certname);
    m.add("__meta_puppetdb_environment", &res.environment);
    m.add("__meta_puppetdb_exported", res.exported.to_string());
    m.add("__meta_puppetdb_file", &res.file);
    m.add("__meta_puppetdb_query", &api.query);
    m.add("__meta_puppetdb_resource", &res.resource);
    m.add("__meta_puppetdb_title", &res.title);
    m.add("__meta_puppetdb_type", &res.r#type);
    if !res.tags.is_empty() {
        m.add("__meta_puppetdb_tags", format!("{SEPARATOR}{}{SEPARATOR}", res.tags.join(SEPARATOR)));
    }
    if api.include_parameters {
        add_parameters(&res.parameters, "__meta_puppetdb_parameter_", &mut m);
    }
    m
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "puppetdb.SDConfig", |key, v| {
            match key {
                "url" => c.url = opt_string(v, key)?.unwrap_or_default(),
                "query" => c.query = opt_string(v, key)?.unwrap_or_default(),
                "include_parameters" => c.include_parameters = opt_bool(v, key)?.unwrap_or_default(),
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
        if self.url.is_empty() {
            bail!("URL is missing");
        }
        let shown = redact_url(&self.url);
        let parsed = Url::parse(&self.url).map_err(|_| anyhow!("cannot parse {shown}"))?;
        if parsed.scheme != "http" && parsed.scheme != "https" {
            bail!("URL {shown} scheme must be 'http' or 'https'");
        }
        if parsed.host.is_empty() {
            bail!("host is missing in URL {shown}");
        }
        if self.query.is_empty() {
            bail!("query missing");
        }
        Ok(ApiConfig {
            client: self.settings.new_client(base_dir, &parsed.to_string())?,
            query: self.query.clone(),
            include_parameters: self.include_parameters,
            port: if self.port == 0 { 80 } else { self.port },
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        let body: Arc<[u8]> = serde_json::json!({"query": api.query}).to_string().into_bytes().into();
        let resp = api.client.get_api_response_with_req_params("/pdb/query/v4", &|req| {
            req.method = "POST".to_owned();
            req.body = Some(Arc::clone(&body));
            req.headers.set("Accept", "application/json");
            req.headers.set("Content-Type", "application/json");
        })?;
        let resources: Vec<Resource> =
            from_json(&resp).map_err(|e| anyhow!("cannot parse PuppetDB response of {} bytes: {e}", resp.len()))?;
        Ok(resources.iter().map(|r| resource_labels(r, api)).collect())
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "url", text(self.url.as_str()));
        put(&mut h, "query", text(self.query.as_str()));
        put(&mut h, "include_parameters", plain(self.include_parameters));
        put(&mut h, "port", plain(self.port));
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("puppetdb_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
