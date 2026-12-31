//! <https://docs.openstack.org/api-ref/compute/#list-servers>
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::{ApiConfig, join_path};
use crate::discovery::common::from_json;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServersDetail {
    pub servers: Vec<Server>,
    #[serde(rename = "servers_links")]
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Link {
    pub href: String,
    pub rel: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Server {
    pub id: String,
    pub tenant_id: String,
    pub user_id: String,
    pub name: String,
    #[serde(rename = "hostid", alias = "hostId")]
    pub host_id: String,
    pub status: String,
    pub addresses: BTreeMap<String, Vec<ServerAddress>>,
    pub metadata: BTreeMap<String, String>,
    pub flavor: ServerFlavor,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServerAddress {
    #[serde(rename = "addr")]
    pub address: String,
    pub version: i64,
    #[serde(rename = "OS-EXT-IPS:type")]
    pub r#type: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct ServerFlavor {
    pub id: String,
}

pub(super) fn parse_servers_detail(data: &[u8]) -> Result<ServersDetail> {
    from_json(data).map_err(|e| anyhow!("cannot parse serversDetail from {} bytes: {e}", data.len()))
}

pub(super) fn add_instance_labels(servers: &[Server], port: i64) -> Vec<Labels<'static>> {
    let mut ms = Vec::new();
    for server in servers {
        let mut common = Labels::new(16);
        common.add("__meta_openstack_instance_id", &server.id);
        common.add("__meta_openstack_instance_status", &server.status);
        common.add("__meta_openstack_instance_name", &server.name);
        common.add("__meta_openstack_project_id", &server.tenant_id);
        common.add("__meta_openstack_user_id", &server.user_id);
        common.add("__meta_openstack_instance_flavor", &server.flavor.id);
        for (k, v) in &server.metadata {
            common.add(sanitize_label_name(&format!("__meta_openstack_tag_{k}")), v);
        }
        for (pool, addresses) in &server.addresses {
            let public = addresses.iter().find(|ip| ip.r#type == "floating").map_or("", |ip| &ip.address);
            for ip in addresses.iter().filter(|ip| !ip.address.is_empty() && ip.r#type != "floating") {
                let mut m = Labels::new(20);
                m.add_from(&common);
                m.add("__meta_openstack_address_pool", pool);
                m.add("__meta_openstack_private_ip", &ip.address);
                if !public.is_empty() {
                    m.add("__meta_openstack_public_ip", public);
                }
                m.add("__address__", join_host_port(&ip.address, port));
                ms.push(m);
            }
        }
    }
    ms
}

pub(super) fn get_servers(api: &ApiConfig) -> Result<Vec<Server>> {
    let creds = api.credentials()?;
    let mut url = join_path(&creds.compute_url.to_string(), &["servers", "detail"])?;
    let mut query = url.query();
    query.set("all_tenants", if api.all_tenants { "true" } else { "false" });
    url.raw_query = query.encode();
    let mut next = url.to_string();
    let mut servers = Vec::new();
    loop {
        let detail = parse_servers_detail(&api.get_api_response(&next)?)?;
        servers.extend(detail.servers);
        match detail.links.into_iter().next() {
            Some(link) => next = link.href,
            None => return Ok(servers),
        }
    }
}

#[cfg(test)]
#[path = "instance_tests.rs"]
mod tests;
