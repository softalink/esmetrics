//! `lib/promscrape/discovery/hetzner`.
mod hcloud;
mod robot;

use std::time::Duration;

use anyhow::{Result, bail};
use esm_http::promauth::yaml;
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, int, opt_string, register};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey};
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.hetznerSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in Hetzner API. This works only if hetzner_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#hetzner_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#hetzner_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    role: String,
    port: Option<i64>,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    port: i64,
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "hetzner.SDConfig", |key, v| {
            match key {
                "role" => c.role = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = if v.is_null() { None } else { Some(int(v, key)?) },
                _ => return c.settings.set_yaml_field(key, v),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    fn api_server(&self) -> Result<&'static str> {
        match self.role.as_str() {
            "robot" if self.settings.http.basic_auth.is_none() => bail!("basic_auth must be set when role is `robot`"),
            "robot" => Ok("https://robot-ws.your-server.de"),
            "hcloud" if self.settings.http.authorization.is_none() => {
                bail!("authorization must be set when role is `hcloud`")
            }
            "hcloud" => Ok("https://api.hetzner.cloud"),
            role => bail!("unexpected role={role:?}; must be one of `robot` or `hcloud`"),
        }
    }
}

impl Lazy for SdConfig {
    type Api = ApiConfig;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, base_dir: &str) -> Result<ApiConfig> {
        let api_server = self.api_server()?;
        let client = self.settings.new_client(base_dir, api_server)?;
        Ok(ApiConfig { client, port: self.port.unwrap_or(80) })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        if self.role == "robot" {
            robot::get_robot_server_labels(&api.client, api.port)
        } else {
            hcloud::get_hcloud_server_labels(&api.client, api.port)
        }
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "role", text(self.role.as_str()));
        if let Some(port) = self.port {
            put(&mut h, "port", plain(port));
        }
        self.settings.http.to_yaml(&mut h);
        self.settings.proxy.to_yaml(&mut h);
        self.settings.proxy_url_to_yaml(&mut h);
        finish(h)
    }
}

register!("hetzner_sd_configs", SdConfig, SD_CHECK_INTERVAL);
