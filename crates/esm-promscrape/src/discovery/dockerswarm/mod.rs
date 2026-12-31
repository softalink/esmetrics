//! `lib/promscrape/discovery/dockerswarm`.
mod network;
mod nodes;
mod services;
mod tasks;

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::promauth::yaml;
use esm_http::url::query_escape;
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::network::{network_labels_by_id, parse_networks};
use self::nodes::{add_node_labels, parse_nodes};
use self::services::{add_services_labels, parse_services_response};
use self::tasks::{add_services_labels_for_task, add_tasks_labels, parse_tasks};
use super::common::{HttpSettings, finish, int, opt_string, put_num, register};
use super::filter::{Filter, parse_filters, put_filters};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey};
use crate::redact::redact_url;
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.dockerswarmSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in dockerswarm. This works only if dockerswarm_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#dockerswarm_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#dockerswarm_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    host: String,
    role: String,
    port: i64,
    filters: Vec<Filter>,
    settings: HttpSettings,
}

struct ApiConfig {
    client: Client,
    port: i64,
    role: String,
    filters_query_arg: String,
}

impl ApiConfig {
    /// The response for `/<kind>`, filtered if the config has the role `kind`.
    fn get(&self, kind: &str) -> Result<Vec<u8>> {
        let mut path = format!("/{kind}");
        if self.role == kind && !self.filters_query_arg.is_empty() {
            path = format!("{path}?filters={}", self.filters_query_arg);
        }
        self.client.get_api_response(&path).map_err(|e| anyhow!("cannot query dockerswarm api for {kind}: {e:#}"))
    }

    fn network_labels(&self) -> Result<std::collections::HashMap<String, Labels<'static>>> {
        Ok(network_labels_by_id(&parse_networks(&self.get("networks")?)?))
    }

    fn node_labels(&self) -> Result<Vec<Labels<'static>>> {
        Ok(add_node_labels(&parse_nodes(&self.get("nodes")?)?, self.port))
    }
}

fn get_filters_query_arg(filters: &[Filter]) -> String {
    if filters.is_empty() {
        return String::new();
    }
    let m: BTreeMap<&str, &Vec<String>> = filters.iter().map(|f| (f.name.as_str(), &f.values)).collect();
    query_escape(&serde_json::json!(m).to_string())
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "dockerswarm.SDConfig", |key, v| {
            match key {
                "host" => c.host = opt_string(v, key)?.unwrap_or_default(),
                "role" => c.role = opt_string(v, key)?.unwrap_or_default(),
                "port" => c.port = int(v, key)?,
                "filters" => c.filters = parse_filters(v)?,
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
        Ok(ApiConfig {
            client: self.settings.new_client(base_dir, &self.host)?,
            port: if self.port == 0 { 80 } else { self.port },
            role: self.role.clone(),
            filters_query_arg: get_filters_query_arg(&self.filters),
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        match self.role.as_str() {
            "tasks" => {
                let tasks = parse_tasks(&api.get("tasks")?)?;
                let services = parse_services_response(&api.get("services")?)?;
                let networks = api.network_labels()?;
                let service_labels = add_services_labels_for_task(&services);
                let nodes = api.node_labels()?;
                Ok(add_tasks_labels(&tasks, &nodes, &service_labels, &networks, &services, api.port))
            }
            "services" => {
                let services = parse_services_response(&api.get("services")?)?;
                Ok(add_services_labels(&services, &api.network_labels()?, api.port))
            }
            "nodes" => api.node_labels(),
            role => bail!("skipping unexpected role={role:?}; must be one of `tasks`, `services` or `nodes`"),
        }
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "host", text(redact_url(&self.host)));
        put(&mut h, "role", text(self.role.as_str()));
        put_num(&mut h, "port", self.port);
        put_filters(&mut h, &self.filters);
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("dockerswarm_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;

/// Labels a service and a task whose only address is `address`, which gets logged.
#[cfg(test)]
pub(super) fn log_bad_addresses_for_tests(address: &str) {
    let services = format!(r#"[{{"Endpoint":{{"VirtualIPs":[{{"Addr":"{address}"}}]}}}}]"#);
    let services = services::parse_services_response(services.as_bytes()).unwrap();
    services::add_services_labels(&services, &Default::default(), 80);
    let task = format!(r#"[{{"NetworksAttachments":[{{"Addresses":["{address}"]}}]}}]"#);
    let task = tasks::parse_tasks(task.as_bytes()).unwrap();
    tasks::add_tasks_labels(&task, &[], &[], &Default::default(), &[], 80);
}
