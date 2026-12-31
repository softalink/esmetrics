//! <https://docs.openstack.org/api-ref/compute/#hypervisors-os-hypervisors>
use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::{ApiConfig, join_path};
use crate::discovery::common::from_json;
use crate::discoveryutil::join_host_port;

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct HypervisorDetail {
    pub hypervisors: Vec<Hypervisor>,
    #[serde(rename = "hypervisors_links")]
    pub links: Vec<HypervisorLink>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct HypervisorLink {
    pub href: String,
    pub rel: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Hypervisor {
    pub host_ip: String,
    pub id: i64,
    #[serde(rename = "hypervisor_hostname")]
    pub hostname: String,
    pub status: String,
    pub state: String,
    #[serde(rename = "hypervisor_type")]
    pub r#type: String,
}

pub(super) fn parse_hypervisor_detail(data: &[u8]) -> Result<HypervisorDetail> {
    from_json(data).map_err(|e| anyhow!("cannot parse hypervisorDetail from {} bytes: {e}", data.len()))
}

pub(super) fn get_hypervisors(api: &ApiConfig) -> Result<Vec<Hypervisor>> {
    let creds = api.credentials()?;
    let mut next = join_path(&creds.compute_url.to_string(), &["os-hypervisors", "detail"])?.to_string();
    let mut hypervisors = Vec::new();
    loop {
        let detail = parse_hypervisor_detail(&api.get_api_response(&next)?)?;
        hypervisors.extend(detail.hypervisors);
        match detail.links.into_iter().next() {
            Some(link) => next = link.href,
            None => return Ok(hypervisors),
        }
    }
}

pub(super) fn add_hypervisor_labels(hypervisors: &[Hypervisor], port: i64) -> Vec<Labels<'static>> {
    let labels = |hv: &Hypervisor| {
        let mut m = Labels::new(8);
        m.add("__address__", join_host_port(&hv.host_ip, port));
        m.add("__meta_openstack_hypervisor_type", &hv.r#type);
        m.add("__meta_openstack_hypervisor_status", &hv.status);
        m.add("__meta_openstack_hypervisor_hostname", &hv.hostname);
        m.add("__meta_openstack_hypervisor_state", &hv.state);
        m.add("__meta_openstack_hypervisor_host_ip", &hv.host_ip);
        m.add("__meta_openstack_hypervisor_id", hv.id.to_string());
        m
    };
    hypervisors.iter().map(labels).collect()
}

#[cfg(test)]
#[path = "hypervisor_tests.rs"]
mod tests;
