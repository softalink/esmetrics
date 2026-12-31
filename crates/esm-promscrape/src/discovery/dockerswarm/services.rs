//! <https://docs.docker.com/engine/api/v1.40/#tag/Service>
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use esm_runtime::errorf;
use serde::Deserialize;
use serde_json::Value;

use crate::discovery::common::from_json;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Service {
    #[serde(rename = "ID", alias = "Id")]
    pub id: String,
    #[serde(rename = "Spec")]
    pub spec: ServiceSpec,
    #[serde(rename = "UpdateStatus")]
    pub update_status: ServiceUpdateStatus,
    #[serde(rename = "Endpoint")]
    pub endpoint: ServiceEndpoint,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServiceSpec {
    #[serde(rename = "Labels")]
    pub labels: BTreeMap<String, String>,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "TaskTemplate")]
    pub task_template: TaskTemplate,
    #[serde(rename = "Mode")]
    pub mode: ServiceSpecMode,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct TaskTemplate {
    #[serde(rename = "ContainerSpec")]
    pub container_spec: ContainerSpec,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ContainerSpec {
    #[serde(rename = "Hostname")]
    pub hostname: String,
    #[serde(rename = "Image")]
    pub image: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServiceSpecMode {
    #[serde(rename = "Global")]
    pub global: Option<Value>,
    #[serde(rename = "Replicated")]
    pub replicated: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServiceUpdateStatus {
    #[serde(rename = "State")]
    pub state: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServiceEndpoint {
    #[serde(rename = "Ports")]
    pub ports: Vec<PortConfig>,
    #[serde(rename = "VirtualIPs")]
    pub virtual_ips: Vec<VirtualIp>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct VirtualIp {
    #[serde(rename = "NetworkID")]
    pub network_id: String,
    #[serde(rename = "Addr")]
    pub addr: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct PortConfig {
    #[serde(rename = "Protocol")]
    pub protocol: String,
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "PublishMode")]
    pub publish_mode: String,
    #[serde(rename = "PublishedPort")]
    pub published_port: i64,
}

pub(super) fn parse_services_response(data: &[u8]) -> Result<Vec<Service>> {
    from_json(data).map_err(|e| anyhow!("cannot parse services from {} bytes: {e}", data.len()))
}

/// The address of `a.b.c.d/n` or its IPv6 form, like `net.ParseCIDR`.
pub(super) fn parse_cidr_ip(cidr: &str) -> Option<IpAddr> {
    let (ip, bits) = cidr.split_once('/')?;
    let ip: IpAddr = ip.parse().ok()?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    (bits.parse::<u32>().ok()? <= max).then(|| ip.to_canonical())
}

fn service_mode(s: &Service) -> &'static str {
    match () {
        () if s.spec.mode.global.is_some() => "global",
        () if s.spec.mode.replicated.is_some() => "replicated",
        () => "",
    }
}

/// The labels of `s` which its services and tasks share.
pub(super) fn add_identity_labels(m: &mut Labels, s: &Service) {
    m.add("__meta_dockerswarm_service_id", &s.id);
    m.add("__meta_dockerswarm_service_name", &s.spec.name);
    m.add("__meta_dockerswarm_service_mode", service_mode(s));
    for (k, v) in &s.spec.labels {
        m.add(sanitize_label_name(&format!("__meta_dockerswarm_service_label_{k}")), v);
    }
}

pub(super) fn add_services_labels(
    services: &[Service],
    networks_labels: &HashMap<String, Labels<'static>>,
    port: i64,
) -> Vec<Labels<'static>> {
    let mut ms = Vec::new();
    for service in services {
        let mut common = Labels::new(10);
        add_identity_labels(&mut common, service);
        let container = &service.spec.task_template.container_spec;
        common.add("__meta_dockerswarm_service_task_container_hostname", &container.hostname);
        common.add("__meta_dockerswarm_service_task_container_image", &container.image);
        common.add("__meta_dockerswarm_service_updating_status", &service.update_status.state);
        for vip in &service.endpoint.virtual_ips {
            if vip.addr.is_empty() {
                continue;
            }
            let Some(ip) = parse_cidr_ip(&vip.addr) else {
                errorf!("cannot parse: {} bytes as cidr for service label add", vip.addr.len());
                continue;
            };
            let ip = ip.to_string();
            let finish = |m: &mut Labels<'static>| {
                m.add_from(&common);
                if let Some(network) = networks_labels.get(&vip.network_id) {
                    m.add_from(network);
                }
                m.remove_duplicates();
            };
            let mut added = false;
            for ep in service.endpoint.ports.iter().filter(|ep| ep.protocol == "tcp") {
                let mut m = Labels::new(24);
                m.add("__address__", join_host_port(&ip, ep.published_port));
                m.add("__meta_dockerswarm_service_endpoint_port_name", &ep.name);
                m.add("__meta_dockerswarm_service_endpoint_port_publish_mode", &ep.publish_mode);
                finish(&mut m);
                ms.push(m);
                added = true;
            }
            if !added {
                let mut m = Labels::new(24);
                m.add("__address__", join_host_port(&ip, port));
                finish(&mut m);
                ms.push(m);
            }
        }
    }
    ms
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
