//! `/v1/health/service/<name>`.
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use vm_protocol::promutil::Labels;

use crate::discovery::common::from_json;
use crate::discoveryutil::{add_tags_to_labels, join_host_port, sanitize_label_name};

/// <https://www.consul.io/api/health.html#list-nodes-for-service>
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ServiceNode {
    #[serde(rename = "Service")]
    pub service: Service,
    #[serde(rename = "Node")]
    pub node: Node,
    #[serde(rename = "Checks")]
    pub checks: Vec<Check>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Service {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Service")]
    pub service: String,
    #[serde(rename = "Address")]
    pub address: String,
    #[serde(rename = "Namespace")]
    pub namespace: String,
    #[serde(rename = "Partition")]
    pub partition: String,
    #[serde(rename = "Port")]
    pub port: i64,
    #[serde(rename = "Tags")]
    pub tags: Vec<String>,
    #[serde(rename = "Meta")]
    pub meta: BTreeMap<String, String>,
    #[serde(rename = "TaggedAddresses")]
    pub tagged_addresses: BTreeMap<String, ServiceTaggedAddress>,
    #[serde(rename = "Datacenter")]
    pub datacenter: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ServiceTaggedAddress {
    #[serde(rename = "Address", alias = "address")]
    pub address: String,
    #[serde(rename = "Port", alias = "port")]
    pub port: i64,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Node {
    #[serde(rename = "Address")]
    pub address: String,
    #[serde(rename = "Datacenter")]
    pub datacenter: String,
    #[serde(rename = "Node")]
    pub node: String,
    #[serde(rename = "Meta")]
    pub meta: BTreeMap<String, String>,
    #[serde(rename = "TaggedAddresses")]
    pub tagged_addresses: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Check {
    #[serde(rename = "CheckID")]
    pub check_id: String,
    #[serde(rename = "Status")]
    pub status: String,
}

pub(crate) fn parse_service_nodes(data: &[u8]) -> Result<Vec<ServiceNode>> {
    from_json(data).map_err(|e| anyhow!("cannot unmarshal ServiceNodes from {:?}: {e}", String::from_utf8_lossy(data)))
}

/// The status of a service with these checks, as Consul computes it.
pub(crate) fn aggregated_status(checks: &[Check]) -> &'static str {
    let (mut warning, mut critical, mut maintenance) = (false, false, false);
    for check in checks {
        if check.check_id == "_node_maintenance" || check.check_id.starts_with("_service_maintenance:") {
            maintenance = true;
            continue;
        }
        match check.status.as_str() {
            "passing" => {}
            "warning" => warning = true,
            "critical" => critical = true,
            _ => return "",
        }
    }
    match () {
        () if maintenance => "maintenance",
        () if critical => "critical",
        () if warning => "warning",
        () => "passing",
    }
}

impl ServiceNode {
    pub fn target_labels(&self, service_name: &str, tag_separator: &str) -> Labels<'static> {
        let (s, n) = (&self.service, &self.node);
        let address = if s.address.is_empty() { &n.address } else { &s.address };
        let mut m = Labels::new(16);
        m.add("__address__", join_host_port(address, s.port));
        m.add("__meta_consul_address", &n.address);
        m.add("__meta_consul_dc", &n.datacenter);
        m.add("__meta_consul_health", aggregated_status(&self.checks));
        m.add("__meta_consul_namespace", &s.namespace);
        m.add("__meta_consul_partition", &s.partition);
        m.add("__meta_consul_node", &n.node);
        m.add("__meta_consul_service", service_name);
        m.add("__meta_consul_service_address", &s.address);
        m.add("__meta_consul_service_id", &s.id);
        m.add("__meta_consul_service_port", s.port.to_string());
        add_tags_to_labels(&mut m, &s.tags, "__meta_consul_", tag_separator);
        for (prefix, map) in [
            ("__meta_consul_metadata_", &n.meta),
            ("__meta_consul_service_metadata_", &s.meta),
            ("__meta_consul_tagged_address_", &n.tagged_addresses),
        ] {
            for (k, v) in map {
                m.add(sanitize_label_name(&format!("{prefix}{k}")), v);
            }
        }
        m
    }
}

pub(crate) fn get_service_nodes_labels(
    services: &BTreeMap<String, Arc<Vec<ServiceNode>>>,
    tag_separator: &str,
) -> Vec<Labels<'static>> {
    let of_service = |(name, nodes): (&String, &Arc<Vec<ServiceNode>>)| {
        nodes.iter().map(|n| n.target_labels(name, tag_separator)).collect::<Vec<_>>()
    };
    services.iter().flat_map(of_service).collect()
}
