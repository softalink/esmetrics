//! <https://docs.docker.com/engine/api/v1.40/#tag/Node>
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use crate::discovery::common::from_json;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Node {
    #[serde(rename = "ID", alias = "Id")]
    pub id: String,
    #[serde(rename = "Spec")]
    pub spec: NodeSpec,
    #[serde(rename = "Description")]
    pub description: NodeDescription,
    #[serde(rename = "Status")]
    pub status: NodeStatus,
    #[serde(rename = "ManagerStatus")]
    pub manager_status: NodeManagerStatus,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NodeSpec {
    #[serde(rename = "Labels")]
    pub labels: BTreeMap<String, String>,
    #[serde(rename = "Role")]
    pub role: String,
    #[serde(rename = "Availability")]
    pub availability: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NodeDescription {
    #[serde(rename = "Hostname")]
    pub hostname: String,
    #[serde(rename = "Platform")]
    pub platform: NodePlatform,
    #[serde(rename = "Engine")]
    pub engine: NodeEngine,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NodePlatform {
    #[serde(rename = "Architecture")]
    pub architecture: String,
    #[serde(rename = "OS")]
    pub os: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NodeEngine {
    #[serde(rename = "EngineVersion")]
    pub engine_version: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NodeStatus {
    #[serde(rename = "State")]
    pub state: String,
    #[serde(rename = "Message")]
    pub message: String,
    #[serde(rename = "Addr")]
    pub addr: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NodeManagerStatus {
    #[serde(rename = "Leader")]
    pub leader: bool,
    #[serde(rename = "Reachability")]
    pub reachability: String,
    #[serde(rename = "Addr")]
    pub addr: String,
}

pub(super) fn parse_nodes(data: &[u8]) -> Result<Vec<Node>> {
    from_json(data).map_err(|e| anyhow!("cannot parse nodes from {} bytes: {e}", data.len()))
}

pub(super) fn add_node_labels(nodes: &[Node], port: i64) -> Vec<Labels<'static>> {
    let labels = |n: &Node| {
        let mut m = Labels::new(16);
        m.add("__address__", join_host_port(&n.status.addr, port));
        m.add("__meta_dockerswarm_node_address", &n.status.addr);
        m.add("__meta_dockerswarm_node_availability", &n.spec.availability);
        m.add("__meta_dockerswarm_node_engine_version", &n.description.engine.engine_version);
        m.add("__meta_dockerswarm_node_hostname", &n.description.hostname);
        m.add("__meta_dockerswarm_node_id", &n.id);
        m.add("__meta_dockerswarm_node_manager_address", &n.manager_status.addr);
        m.add("__meta_dockerswarm_node_manager_leader", n.manager_status.leader.to_string());
        m.add("__meta_dockerswarm_node_manager_reachability", &n.manager_status.reachability);
        m.add("__meta_dockerswarm_node_platform_architecture", &n.description.platform.architecture);
        m.add("__meta_dockerswarm_node_platform_os", &n.description.platform.os);
        m.add("__meta_dockerswarm_node_role", &n.spec.role);
        m.add("__meta_dockerswarm_node_status", &n.status.state);
        for (k, v) in &n.spec.labels {
            m.add(sanitize_label_name(&format!("__meta_dockerswarm_node_label_{k}")), v);
        }
        m
    };
    nodes.iter().map(labels).collect()
}

#[cfg(test)]
#[path = "nodes_tests.rs"]
mod tests;
