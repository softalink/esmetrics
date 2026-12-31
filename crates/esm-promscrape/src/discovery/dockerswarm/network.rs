//! <https://docs.docker.com/engine/api/v1.40/#tag/Network>
use std::collections::{BTreeMap, HashMap};

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use crate::discovery::common::from_json;
use crate::discoveryutil::sanitize_label_name;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Network {
    #[serde(rename = "ID", alias = "Id")]
    pub id: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Scope")]
    pub scope: String,
    #[serde(rename = "Internal")]
    pub internal: bool,
    #[serde(rename = "Ingress")]
    pub ingress: bool,
    #[serde(rename = "Labels")]
    pub labels: BTreeMap<String, String>,
}

pub(super) fn parse_networks(data: &[u8]) -> Result<Vec<Network>> {
    from_json(data).map_err(|e| anyhow!("cannot parse networks from {} bytes: {e}", data.len()))
}

pub(super) fn network_labels_by_id(networks: &[Network]) -> HashMap<String, Labels<'static>> {
    let labels = |n: &Network| {
        let mut m = Labels::new(8);
        m.add("__meta_dockerswarm_network_id", &n.id);
        m.add("__meta_dockerswarm_network_name", &n.name);
        m.add("__meta_dockerswarm_network_internal", n.internal.to_string());
        m.add("__meta_dockerswarm_network_ingress", n.ingress.to_string());
        m.add("__meta_dockerswarm_network_scope", &n.scope);
        for (k, v) in &n.labels {
            m.add(sanitize_label_name(&format!("__meta_dockerswarm_network_label_{k}")), v);
        }
        (n.id.clone(), m)
    };
    networks.iter().map(labels).collect()
}

#[cfg(test)]
#[path = "network_tests.rs"]
mod tests;
