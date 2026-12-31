//! `lib/promscrape/discovery/eureka`.
mod xml;

use std::time::Duration;

use anyhow::Result;
use esm_http::promauth::yaml;
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::xml::{Applications, parse_api_response};
use super::common::{HttpSettings, finish, opt_string, put_str, register, with_scheme};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, join_host_port, sanitize_label_name};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.eurekaSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in eureka. This works only if eureka_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#eureka_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#eureka>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    settings: HttpSettings,
}

fn add_instance_labels(apps: &Applications) -> Vec<Labels<'static>> {
    let mut ms = Vec::new();
    for app in &apps.applications {
        for i in &app.instances {
            let port = if i.port.port != 0 { i.port.port } else { 80 };
            let mut m = Labels::new(24);
            m.add("__address__", join_host_port(&i.host_name, port));
            m.add("instance", &i.instance_id);
            for (name, value) in [
                ("__meta_eureka_app_name", &app.name),
                ("__meta_eureka_app_instance_hostname", &i.host_name),
                ("__meta_eureka_app_instance_homepage_url", &i.home_page_url),
                ("__meta_eureka_app_instance_statuspage_url", &i.status_page_url),
                ("__meta_eureka_app_instance_healthcheck_url", &i.health_check_url),
                ("__meta_eureka_app_instance_ip_addr", &i.ip_addr),
                ("__meta_eureka_app_instance_vip_address", &i.vip_address),
                ("__meta_eureka_app_instance_secure_vip_address", &i.secure_vip_address),
                ("__meta_eureka_app_instance_status", &i.status),
            ] {
                m.add(name, value);
            }
            m.add("__meta_eureka_app_instance_country_id", i.country_id.to_string());
            m.add("__meta_eureka_app_instance_id", &i.instance_id);
            if i.port.port != 0 {
                m.add("__meta_eureka_app_instance_port", i.port.port.to_string());
                m.add("__meta_eureka_app_instance_port_enabled", i.port.enabled.to_string());
            }
            if i.secure_port.port != 0 {
                m.add("__meta_eureka_app_instance_secure_port", i.secure_port.port.to_string());
                m.add("__meta_eureka_app_instance_secure_port_enabled", i.secure_port.enabled.to_string());
            }
            let dc = &i.data_center_info;
            if !dc.name.is_empty() {
                m.add("__meta_eureka_app_instance_datacenterinfo_name", &dc.name);
                for tag in &dc.metadata.items {
                    let name = format!("__meta_eureka_app_instance_datacenterinfo_metadata_{}", tag.name);
                    m.add(sanitize_label_name(&name), &tag.content);
                }
            }
            for tag in &i.metadata.items {
                let name = format!("__meta_eureka_app_instance_metadata_{}", tag.name);
                m.add(sanitize_label_name(&name), &tag.content);
            }
            ms.push(m);
        }
    }
    ms
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "eureka.SDConfig", |key, v| {
            if key != "server" {
                return c.settings.set_yaml_field(key, v);
            }
            c.server = opt_string(v, key)?.unwrap_or_default();
            Ok(true)
        })?;
        Ok(c)
    }
}

impl Lazy for SdConfig {
    type Api = Client;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, base_dir: &str) -> Result<Client> {
        let api_server = with_scheme(&self.server, "localhost:8080/eureka/v2", &self.settings);
        self.settings.new_client(base_dir, &api_server)
    }

    fn labels(&self, client: &Client) -> Result<Vec<Labels<'static>>> {
        let data = client.get_api_response("/apps")?;
        Ok(add_instance_labels(&parse_api_response(&data)?))
    }

    fn stop(client: &Client) {
        client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "server", &self.server);
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("eureka_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
