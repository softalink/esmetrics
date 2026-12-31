//! `role: node`.
use std::collections::HashSet;

use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::types::ObjectMeta;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

/// <https://kubernetes.io/docs/reference/generated/kubernetes-api/v1.17/#node-v1-core>
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Node {
    pub metadata: ObjectMeta,
    pub status: NodeStatus,
    pub spec: NodeSpec,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct NodeStatus {
    pub addresses: Vec<NodeAddress>,
    #[serde(rename = "daemonEndpoints")]
    pub daemon_endpoints: NodeDaemonEndpoints,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct NodeSpec {
    #[serde(rename = "providerID")]
    pub provider_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct NodeAddress {
    #[serde(rename = "type")]
    pub r#type: String,
    pub address: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct NodeDaemonEndpoints {
    #[serde(rename = "kubeletEndpoint")]
    pub kubelet_endpoint: DaemonEndpoint,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct DaemonEndpoint {
    #[serde(rename = "Port", alias = "port")]
    pub port: i64,
}

fn node_addr(nas: &[NodeAddress]) -> &str {
    ["InternalIP", "InternalDNS", "ExternalIP", "ExternalDNS", "LegacyHostIP", "Hostname"]
        .iter()
        .filter_map(|t| nas.iter().find(|na| na.r#type == *t))
        .map(|na| na.address.as_str())
        .find(|a| !a.is_empty())
        .unwrap_or("")
}

impl Node {
    pub fn get_target_labels(&self) -> Vec<Labels<'static>> {
        let addr = node_addr(&self.status.addresses);
        if addr.is_empty() {
            return Vec::new();
        }
        let mut m = Labels::new(32);
        m.add("__address__", join_host_port(addr, self.status.daemon_endpoints.kubelet_endpoint.port));
        m.add("instance", &self.metadata.name);
        m.add("__meta_kubernetes_node_name", &self.metadata.name);
        m.add("__meta_kubernetes_node_provider_id", &self.spec.provider_id);
        self.metadata.register_labels_and_annotations("__meta_kubernetes_node", &mut m);
        let mut used = HashSet::new();
        for a in &self.status.addresses {
            if used.insert(&a.r#type) {
                m.add(sanitize_label_name(&format!("__meta_kubernetes_node_address_{}", a.r#type)), &a.address);
            }
        }
        vec![m]
    }
}

#[cfg(test)]
#[path = "node_tests.rs"]
mod tests;
