//! `lib/promscrape/discovery/ovhcloud`.
mod common;
mod dedicated_server;
mod vps;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::promauth::{Secret, yaml};
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use parking_lot::Mutex;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, opt_secret, opt_string, register, secret_or_null};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey};
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.ovhcloudSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in OVH Cloud API. This works only if ovhcloud_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#ovhcloud_sd_configs for details");

fn api_server(endpoint: &str) -> Option<&'static str> {
    Some(match endpoint {
        "" | "ovh-eu" => "https://eu.api.ovh.com/1.0",
        "ovh-ca" => "https://ca.api.ovh.com/1.0",
        "ovh-us" => "https://api.us.ovhcloud.com/1.0",
        "kimsufi-eu" => "https://eu.api.kimsufi.com/1.0",
        "kimsufi-ca" => "https://ca.api.kimsufi.com/1.0",
        "soyoustart-eu" => "https://eu.api.soyoustart.com/1.0",
        "soyoustart-ca" => "https://ca.api.soyoustart.com/1.0",
        _ => return None,
    })
}

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#ovhcloud_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    endpoint: String,
    application_key: String,
    application_secret: Option<Secret>,
    consumer_key: Option<Secret>,
    service: String,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    application_key: String,
    application_secret: String,
    consumer_key: String,
    /// How far the local clock is ahead of the server's, in nanoseconds.
    time_delta: Mutex<Option<i64>>,
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "ovhcloud.SDConfig", |key, v| {
            match key {
                "endpoint" => c.endpoint = opt_string(v, key)?.unwrap_or_default(),
                "application_key" => c.application_key = opt_string(v, key)?.unwrap_or_default(),
                "application_secret" => c.application_secret = opt_secret(v, key)?,
                "consumer_key" => c.consumer_key = opt_secret(v, key)?,
                "service" => c.service = opt_string(v, key)?.unwrap_or_default(),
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
        let Some(api_server) = api_server(&self.endpoint) else {
            bail!(
                "unsupported `endpoint` for ovhcloud sd: {}, see: https://docs.victoriametrics.com/victoriametrics/sd_configs/#ovhcloud_sd_configs",
                self.endpoint
            );
        };
        let client = self.settings.new_client(base_dir, api_server)?;
        let secret = |s: &Option<Secret>| s.clone().unwrap_or_default().0;
        Ok(ApiConfig {
            client,
            application_key: self.application_key.clone(),
            application_secret: secret(&self.application_secret),
            consumer_key: secret(&self.consumer_key),
            time_delta: Mutex::new(None),
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        match self.service.as_str() {
            "dedicated_server" => dedicated_server::get_dedicated_server_labels(api),
            "vps" => vps::get_vps_labels(api),
            service => Err(anyhow!(
                "skipping unexpected service={service:?}; only `dedicated_server` and `vps` are supported for now"
            )),
        }
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "endpoint", text(self.endpoint.as_str()));
        put(&mut h, "application_key", text(self.application_key.as_str()));
        put(&mut h, "application_secret", secret_or_null(&self.application_secret));
        put(&mut h, "consumer_key", secret_or_null(&self.consumer_key));
        put(&mut h, "service", text(self.service.as_str()));
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("ovhcloud_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
