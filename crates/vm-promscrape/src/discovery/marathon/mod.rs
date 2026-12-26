//! `lib/promscrape/discovery/marathon`.
use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use vm_http::netutil::join_host_port;
use vm_http::promauth::yaml;
use vm_protocol::promutil::Labels;
use vm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, from_json, register};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, sanitize_label_name};
use crate::redact::redact_url;
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.marathonSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Marathon REST API. This works only if marathon_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#marathon_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#marathon_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    servers: Vec<String>,
    settings: HttpSettings,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct AppList {
    apps: Vec<App>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct App {
    id: String,
    tasks: Vec<Task>,
    #[serde(rename = "tasksRunning")]
    tasks_running: i64,
    labels: BTreeMap<String, String>,
    container: Container,
    #[serde(rename = "portDefinitions")]
    port_definitions: Vec<PortDefinition>,
    networks: Vec<Network>,
    #[serde(rename = "requirePorts")]
    require_ports: bool,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Task {
    id: String,
    host: String,
    ports: Vec<u32>,
    #[serde(rename = "ipAddresses")]
    ip_addresses: Vec<IpAddr>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct IpAddr {
    #[serde(rename = "ipAddress")]
    ip_address: String,
    protocol: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Container {
    docker: DockerContainer,
    #[serde(rename = "portMappings")]
    port_mappings: Vec<PortMapping>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct DockerContainer {
    image: String,
    #[serde(rename = "portMappings")]
    port_mappings: Vec<PortMapping>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct PortMapping {
    labels: BTreeMap<String, String>,
    #[serde(rename = "containerPort")]
    container_port: u32,
    #[serde(rename = "hostPort")]
    host_port: u32,
    #[serde(rename = "servicePort")]
    service_port: u32,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct PortDefinition {
    labels: BTreeMap<String, String>,
    port: u32,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Network {
    name: String,
    mode: String,
}

impl App {
    fn is_container_net(&self) -> bool {
        self.networks.first().is_some_and(|n| n.mode == "container")
    }
}

type PortLabels<'a> = (u32, &'a BTreeMap<String, String>);

fn app_labels(app: &App) -> Vec<Labels<'static>> {
    let container_net = app.is_container_net();
    let mapping = |p: &'_ PortMapping| if container_net { p.container_port } else { p.host_port };
    let mappings = |ps: &'_ [PortMapping]| -> Vec<(u32, BTreeMap<String, String>)> {
        ps.iter().map(|p| (mapping(p), p.labels.clone())).collect()
    };
    let (mut ports, prefix) = if !app.container.port_mappings.is_empty() {
        (mappings(&app.container.port_mappings), "__meta_marathon_port_mapping_label_")
    } else if !app.container.docker.port_mappings.is_empty() {
        (mappings(&app.container.docker.port_mappings), "__meta_marathon_port_mapping_label_")
    } else {
        let definition = |p: &PortDefinition| (if app.require_ports { p.port } else { 0 }, p.labels.clone());
        (app.port_definitions.iter().map(definition).collect(), "__meta_marathon_port_definition_label_")
    };
    let mut common = Labels::new(5);
    common.add("__meta_marathon_app", &app.id);
    common.add("__meta_marathon_image", &app.container.docker.image);
    for (k, v) in &app.labels {
        common.add(format!("__meta_marathon_app_label_{}", sanitize_label_name(k)), v);
    }
    let mut ms = Vec::with_capacity(app.tasks.len());
    for t in &app.tasks {
        // Without port settings, the ports of the first task which has some serve all.
        if ports.is_empty() {
            ports = t.ports.iter().map(|p| (*p, BTreeMap::new())).collect();
        }
        let mut m = common.clone();
        let host = match t.ip_addresses.first() {
            Some(ip) if container_net => &ip.ip_address,
            _ => &t.host,
        };
        let n = ports.len();
        for (i, (port, labels)) in ports.iter().enumerate() {
            let port: PortLabels = (*port, labels);
            let number = match t.ports.get(i) {
                Some(p) if port.0 == 0 && t.ports.len() == n => *p,
                _ => port.0,
            };
            m.add("__address__", join_host_port(host, &number.to_string()));
            m.add("__meta_marathon_task", &t.id);
            m.add("__meta_marathon_port_index", i.to_string());
            for (k, v) in port.1 {
                m.add(format!("{prefix}{}", sanitize_label_name(k)), v);
            }
        }
        ms.push(m);
    }
    ms
}

fn apps_labels(apps: &AppList) -> Vec<Labels<'static>> {
    apps.apps.iter().flat_map(app_labels).collect()
}

/// The running applications, from a random server.
fn get_apps_list(clients: &[Client]) -> Result<AppList> {
    if clients.is_empty() {
        bail!("`servers` cannot be empty in `marathon_sd_config`");
    }
    // Any fast changing number serves to spread the load.
    let pick = vm_runtime::clock::monotonic_nanos() as u64 >> 10;
    let client = &clients[pick as usize % clients.len()];
    let path = "/v2/apps/?embed=apps.tasks";
    let resp = client.get_api_response(path).map_err(|e| anyhow!("cannot get Marathon response from {path}: {e:#}"))?;
    from_json(&resp).map_err(|e| {
        anyhow!("cannot unmarshal AppList obtained from {path:?}: {e}; response={:?}", String::from_utf8_lossy(&resp))
    })
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "marathon.SDConfig", |key, v| {
            if key != "servers" {
                return c.settings.set_yaml_field(key, v);
            }
            c.servers = yaml::string_list(v, key)?;
            Ok(true)
        })?;
        Ok(c)
    }
}

impl Lazy for SdConfig {
    type Api = Vec<Client>;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, base_dir: &str) -> Result<Vec<Client>> {
        let client = |server: &String| {
            self.settings
                .new_client(base_dir, server)
                .map_err(|e| anyhow!("cannot create client for {:?}: {e:#}", redact_url(server)))
        };
        self.servers.iter().map(client).collect()
    }

    fn labels(&self, clients: &Vec<Client>) -> Result<Vec<Labels<'static>>> {
        Ok(apps_labels(&get_apps_list(clients)?))
    }

    fn stop(clients: &Vec<Client>) {
        clients.iter().for_each(Client::stop);
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "servers", Yaml::Array(self.servers.iter().map(|s| text(redact_url(s))).collect()));
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("marathon_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
