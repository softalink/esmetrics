//! `lib/promscrape/discovery/yandexcloud`.
mod api;
mod instance;

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::promauth::{Options, Secret, TlsConfig, yaml};
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::api::ApiConfig;
use super::common::{finish, opt_secret, opt_string, put_list, put_str, register, secret_or_null};
use super::lazy::Lazy;
use super::raw::RawClient;
use crate::discoveryutil::ConfigKey;
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.yandexcloudSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Yandex Cloud API. This works only if yandexcloud_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#yandexcloud_sd_configs for details");

/// Go sets no timeout; a bound keeps a silent server from blocking the discovery for good.
const TIMEOUT: Duration = Duration::from_secs(60);

/// <https://docs.victoriametrics.com/victoriametrics/sd_configs/#yandexcloud_sd_configs>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    service: String,
    yandex_passport_oauth_token: Option<Secret>,
    api_endpoint: String,
    folder_ids: Vec<String>,
    tls_config: Option<TlsConfig>,
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "yandexcloud.SDConfig", |key, v| {
            match key {
                "service" => c.service = opt_string(v, key)?.unwrap_or_default(),
                "yandex_passport_oauth_token" => c.yandex_passport_oauth_token = opt_secret(v, key)?,
                "api_endpoint" => c.api_endpoint = opt_string(v, key)?.unwrap_or_default(),
                "folder_ids" => c.folder_ids = yaml::string_list(v, key)?,
                "tls_config" => {
                    c.tls_config = if v.is_null() { None } else { Some(TlsConfig::from_yaml(v)?) };
                }
                _ => return Ok(false),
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
        let auth = match &self.tls_config {
            Some(tls) => {
                let opts =
                    Options { base_dir: base_dir.to_owned(), tls_config: Some(tls.clone()), ..Options::default() };
                Some(opts.new_config().map_err(|e| anyhow!("cannot parse TLS config: {e:#}"))?)
            }
            None => None,
        };
        let client = RawClient::new("vm_promscrape_discovery_yandex", auth.as_ref(), None, TIMEOUT);
        let api_endpoint =
            if self.api_endpoint.is_empty() { "https://api.cloud.yandex.net" } else { &self.api_endpoint };
        let token = self.yandex_passport_oauth_token.as_ref().map(|t| t.0.clone());
        ApiConfig::new(client, api_endpoint, token, self.folder_ids.clone())
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        if self.service != "compute" {
            bail!("skipping unexpected service={:?}; only `compute` supported for now", self.service);
        }
        instance::get_instances_labels(api)
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "service", text(self.service.as_str()));
        if self.yandex_passport_oauth_token.is_some() {
            put(&mut h, "yandex_passport_oauth_token", secret_or_null(&self.yandex_passport_oauth_token));
        }
        put_str(&mut h, "api_endpoint", &self.api_endpoint);
        put_list(&mut h, "folder_ids", &self.folder_ids);
        if let Some(tls) = &self.tls_config {
            let mut m = Hash::new();
            tls.to_yaml(&mut m);
            put(&mut h, "tls_config", Yaml::Hash(m));
        }
        finish(h)
    }
}

register!("yandexcloud_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
