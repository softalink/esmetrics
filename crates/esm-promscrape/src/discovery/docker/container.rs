//! <https://docs.docker.com/engine/api/v1.40/#tag/Container>
use std::collections::{BTreeMap, HashMap};

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use crate::discovery::common::from_json;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Container {
    #[serde(rename = "Id", alias = "ID")]
    pub id: String,
    #[serde(rename = "Names")]
    pub names: Vec<String>,
    #[serde(rename = "Labels")]
    pub labels: BTreeMap<String, String>,
    #[serde(rename = "Ports")]
    pub ports: Vec<ContainerPort>,
    #[serde(rename = "HostConfig")]
    pub host_config: ContainerHostConfig,
    #[serde(rename = "NetworkSettings")]
    pub network_settings: ContainerNetworkSettings,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ContainerPort {
    #[serde(rename = "IP")]
    pub ip: String,
    #[serde(rename = "PrivatePort")]
    pub private_port: i64,
    #[serde(rename = "PublicPort")]
    pub public_port: i64,
    #[serde(rename = "Type")]
    pub r#type: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ContainerHostConfig {
    #[serde(rename = "NetworkMode")]
    pub network_mode: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ContainerNetworkSettings {
    #[serde(rename = "Networks")]
    pub networks: BTreeMap<String, ContainerNetwork>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ContainerNetwork {
    #[serde(rename = "GlobalIPv6Address")]
    pub global_ipv6_address: String,
    #[serde(rename = "IPAddress")]
    pub ip_address: String,
    #[serde(rename = "NetworkID")]
    pub network_id: String,
}

pub(super) fn parse_containers(data: &[u8]) -> Result<Vec<Container>> {
    from_json(data).map_err(|e| anyhow!("cannot parse containers from {} bytes: {e}", data.len()))
}

pub(super) fn add_containers_labels(
    containers: &[Container],
    network_labels: &HashMap<String, Labels<'static>>,
    default_port: i64,
    host_networking_host: &str,
    match_first_network: bool,
) -> Vec<Labels<'static>> {
    let by_id: HashMap<&str, &Container> = containers.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut ms = Vec::new();
    for c in containers {
        if c.names.is_empty() {
            continue;
        }
        let mut networks = &c.network_settings.networks;
        let mut network_mode = c.host_config.network_mode.as_str();
        // A container without networks of its own uses those of the one it is linked to.
        // The number of steps is bounded, so that a cycle of links ends.
        for _ in 0..containers.len() {
            if !networks.is_empty() {
                break;
            }
            let Some(linked) = network_mode.strip_prefix("container:").and_then(|id| by_id.get(id)) else { break };
            networks = &linked.network_settings.networks;
            network_mode = &linked.host_config.network_mode;
        }
        let limit = if match_first_network { 1 } else { networks.len() };
        for n in networks.values().take(limit) {
            let ip = if n.ip_address.is_empty() { &n.global_ipv6_address } else { &n.ip_address };
            let network = network_labels.get(&n.network_id);
            let mut added = false;
            for p in c.ports.iter().filter(|p| p.r#type == "tcp") {
                let mut m = Labels::new(16);
                m.add("__address__", join_host_port(ip, p.private_port));
                m.add("__meta_docker_network_ip", ip);
                m.add("__meta_docker_port_private", p.private_port.to_string());
                if p.public_port > 0 {
                    m.add("__meta_docker_port_public", p.public_port.to_string());
                    m.add("__meta_docker_port_public_ip", &p.ip);
                }
                add_common_labels(&mut m, c, network);
                m.remove_duplicates();
                ms.push(m);
                added = true;
            }
            if !added {
                let mut m = Labels::new(16);
                if c.host_config.network_mode != "host" {
                    m.add("__address__", join_host_port(ip, default_port));
                } else {
                    m.add("__address__", host_networking_host);
                }
                m.add("__meta_docker_network_ip", ip);
                add_common_labels(&mut m, c, network);
                m.remove_duplicates();
                ms.push(m);
            }
        }
    }
    ms
}

fn add_common_labels(m: &mut Labels<'static>, c: &Container, network: Option<&Labels<'static>>) {
    m.add("__meta_docker_container_id", &c.id);
    m.add("__meta_docker_container_name", c.names.first().map_or("", String::as_str));
    m.add("__meta_docker_container_network_mode", &c.host_config.network_mode);
    for (k, v) in &c.labels {
        m.add(sanitize_label_name(&format!("__meta_docker_container_label_{k}")), v);
    }
    if let Some(network) = network {
        m.add_from(network);
    }
}

#[cfg(test)]
#[path = "container_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "container_link_tests.rs"]
mod link_tests;
