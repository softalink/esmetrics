//! <https://docs.docker.com/engine/api/v1.40/#tag/Task>
use std::collections::{BTreeMap, HashMap};

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use esm_runtime::errorf;
use serde::Deserialize;

use super::network::Network;
use super::services::{PortConfig, Service, add_identity_labels, parse_cidr_ip};
use crate::discovery::common::from_json;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Task {
    #[serde(rename = "ID", alias = "Id")]
    pub id: String,
    #[serde(rename = "ServiceID")]
    pub service_id: String,
    #[serde(rename = "NodeID")]
    pub node_id: String,
    #[serde(rename = "DesiredState")]
    pub desired_state: String,
    #[serde(rename = "NetworksAttachments")]
    pub networks_attachments: Vec<NetworkAttachment>,
    #[serde(rename = "Status")]
    pub status: TaskStatus,
    #[serde(rename = "Spec")]
    pub spec: TaskSpec,
    #[serde(rename = "Slot")]
    pub slot: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NetworkAttachment {
    #[serde(rename = "Addresses")]
    pub addresses: Vec<String>,
    #[serde(rename = "Network")]
    pub network: Network,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct TaskStatus {
    #[serde(rename = "State")]
    pub state: String,
    #[serde(rename = "ContainerStatus")]
    pub container_status: ContainerStatus,
    #[serde(rename = "PortStatus")]
    pub port_status: PortStatus,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ContainerStatus {
    #[serde(rename = "ContainerID")]
    pub container_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct PortStatus {
    #[serde(rename = "Ports")]
    pub ports: Vec<PortConfig>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct TaskSpec {
    #[serde(rename = "ContainerSpec")]
    pub container_spec: TaskContainerSpec,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct TaskContainerSpec {
    #[serde(rename = "Labels")]
    pub labels: BTreeMap<String, String>,
}

pub(super) fn parse_tasks(data: &[u8]) -> Result<Vec<Task>> {
    from_json(data).map_err(|e| anyhow!("cannot parse tasks from {} bytes: {e}", data.len()))
}

pub(super) fn add_services_labels_for_task(services: &[Service]) -> Vec<Labels<'static>> {
    let labels = |s: &Service| {
        let mut m = Labels::new(3);
        add_identity_labels(&mut m, s);
        m
    };
    services.iter().map(labels).collect()
}

/// Appends the labels of the set in `src` whose `key` is `value`.
fn add_labels(dst: &mut Labels<'static>, src: &[Labels<'static>], key: &str, value: &str) {
    if let Some(m) = src.iter().find(|m| m.get(key) == value.as_bytes()) {
        dst.add_from(m);
    }
}

pub(super) fn add_tasks_labels(
    tasks: &[Task],
    nodes_labels: &[Labels<'static>],
    services_labels: &[Labels<'static>],
    networks_labels: &HashMap<String, Labels<'static>>,
    services: &[Service],
    port: i64,
) -> Vec<Labels<'static>> {
    let mut ms = Vec::new();
    for task in tasks {
        let mut common = Labels::new(8);
        common.add("__meta_dockerswarm_task_id", &task.id);
        common.add("__meta_dockerswarm_task_container_id", &task.status.container_status.container_id);
        common.add("__meta_dockerswarm_task_desired_state", &task.desired_state);
        common.add("__meta_dockerswarm_task_slot", task.slot.to_string());
        common.add("__meta_dockerswarm_task_state", &task.status.state);
        for (k, v) in &task.spec.container_spec.labels {
            common.add(sanitize_label_name(&format!("__meta_dockerswarm_container_label_{k}")), v);
        }
        let service_ports = services.iter().find(|s| s.id == task.service_id).map_or(&[][..], |s| &s.endpoint.ports);
        add_labels(&mut common, services_labels, "__meta_dockerswarm_service_id", &task.service_id);
        add_labels(&mut common, nodes_labels, "__meta_dockerswarm_node_id", &task.node_id);
        let node_address = String::from_utf8_lossy(common.get("__meta_dockerswarm_node_address")).into_owned();
        for p in task.status.port_status.ports.iter().filter(|p| p.protocol == "tcp") {
            let mut m = Labels::new(10);
            m.add_from(&common);
            m.add("__address__", join_host_port(&node_address, p.published_port));
            m.add("__meta_dockerswarm_task_port_publish_mode", &p.publish_mode);
            m.remove_duplicates();
            ms.push(m);
        }
        for na in &task.networks_attachments {
            let network = networks_labels.get(&na.network.id);
            let base = || {
                let mut m = Labels::new(20);
                m.add_from(&common);
                if let Some(network) = network {
                    m.add_from(network);
                }
                m
            };
            for address in &na.addresses {
                let Some(ip) = parse_cidr_ip(address) else {
                    errorf!("cannot parse task network attachments address: {} bytes as net CIDR", address.len());
                    continue;
                };
                let ip = ip.to_string();
                let mut added = false;
                for ep in service_ports.iter().filter(|ep| ep.protocol == "tcp") {
                    let mut m = base();
                    m.add("__address__", join_host_port(&ip, ep.published_port));
                    m.add("__meta_dockerswarm_task_port_publish_mode", &ep.publish_mode);
                    m.remove_duplicates();
                    ms.push(m);
                    added = true;
                }
                if !added {
                    let mut m = base();
                    m.add("__address__", join_host_port(&ip, port));
                    m.remove_duplicates();
                    ms.push(m);
                }
            }
        }
    }
    ms
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod tests;
