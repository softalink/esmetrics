//! <https://cloud.google.com/compute/docs/reference/rest/v1/instances/list>
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use vm_protocol::promutil::Labels;

use crate::discovery::common::from_json;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct InstanceList {
    pub items: Vec<Instance>,
    pub next_page_token: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Instance {
    pub id: String,
    pub name: String,
    pub status: String,
    pub machine_type: String,
    pub zone: String,
    pub network_interfaces: Vec<NetworkInterface>,
    pub tags: TagList,
    pub metadata: MetadataList,
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct NetworkInterface {
    pub name: String,
    pub network: String,
    pub subnetwork: String,
    #[serde(rename = "networkIP")]
    pub network_ip: String,
    pub ipv6_address: String,
    pub access_configs: Vec<AccessConfig>,
    pub ipv6_access_configs: Vec<Ipv6AccessConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct AccessConfig {
    #[serde(rename = "type")]
    pub r#type: String,
    #[serde(rename = "natIP")]
    pub nat_ip: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Ipv6AccessConfig {
    #[serde(rename = "type")]
    pub r#type: String,
    pub external_ipv6: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct TagList {
    pub items: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct MetadataList {
    pub items: Vec<MetadataEntry>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct MetadataEntry {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ZoneList {
    pub items: Vec<Zone>,
    pub next_page_token: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Zone {
    pub name: String,
}

fn parse<T: DeserializeOwned>(data: &[u8], what: &str) -> Result<T> {
    from_json(data).map_err(|e| anyhow!("cannot unmarshal {what} from {:?}: {e}", String::from_utf8_lossy(data)))
}

pub(super) fn parse_instance_list(data: &[u8]) -> Result<InstanceList> {
    parse(data, "InstanceList")
}

pub(super) fn parse_zone_list(data: &[u8]) -> Result<ZoneList> {
    parse(data, "ZoneList")
}

impl Instance {
    pub fn append_target_labels(&self, ms: &mut Vec<Labels<'static>>, project: &str, tag_separator: &str, port: i64) {
        let Some(iface) = self.network_interfaces.first() else { return };
        let mut m = Labels::new(24);
        m.add("__address__", join_host_port(&iface.network_ip, port));
        m.add("__meta_gce_instance_id", &self.id);
        m.add("__meta_gce_instance_status", &self.status);
        m.add("__meta_gce_instance_name", &self.name);
        m.add("__meta_gce_machine_type", &self.machine_type);
        m.add("__meta_gce_network", &iface.network);
        m.add("__meta_gce_private_ip", &iface.network_ip);
        m.add("__meta_gce_project", project);
        m.add("__meta_gce_subnetwork", &iface.subnetwork);
        m.add("__meta_gce_zone", &self.zone);
        for i in &self.network_interfaces {
            m.add(sanitize_label_name(&format!("__meta_gce_interface_ipv4_{}", i.name)), &i.network_ip);
        }
        if !self.tags.items.is_empty() {
            let tags = self.tags.items.join(tag_separator);
            m.add("__meta_gce_tags", format!("{tag_separator}{tags}{tag_separator}"));
        }
        for item in &self.metadata.items {
            m.add(sanitize_label_name(&format!("__meta_gce_metadata_{}", item.key)), &item.value);
        }
        for (name, value) in &self.labels {
            m.add(sanitize_label_name(&format!("__meta_gce_label_{name}")), value);
        }
        if let Some(ac) = iface.access_configs.first().filter(|ac| ac.r#type == "ONE_TO_ONE_NAT") {
            m.add("__meta_gce_public_ip", &ac.nat_ip);
        }
        if let Some(ac) = iface.ipv6_access_configs.first().filter(|ac| ac.r#type == "DIRECT_IPV6") {
            m.add("__meta_gce_public_ipv6", &ac.external_ipv6);
        }
        if !iface.ipv6_address.is_empty() {
            m.add("__meta_gce_internal_ipv6", &iface.ipv6_address);
        }
        ms.push(m);
    }
}
