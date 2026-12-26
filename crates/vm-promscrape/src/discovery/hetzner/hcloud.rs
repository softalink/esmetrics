//! <https://docs.hetzner.cloud/#servers>
use std::collections::BTreeMap;
use std::net::IpAddr;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use vm_protocol::promutil::Labels;

use crate::discovery::common::from_json;
use crate::discoveryutil::{Client, join_host_port, sanitize_label_name};

#[derive(Default, Deserialize)]
#[serde(default)]
struct HCloudNetworksList {
    meta: HCloudMeta,
    networks: Vec<HCloudNetwork>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudNetwork {
    name: String,
    id: i64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HCloudServerList {
    meta: HCloudMeta,
    servers: Vec<HCloudServer>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudServer {
    id: i64,
    name: String,
    status: String,
    public_net: HCloudPublicNet,
    private_net: Vec<HCloudPrivateNet>,
    server_type: HCloudServerType,
    datacenter: HCloudDatacenter,
    location: HCloudLocation,
    image: Option<HCloudImage>,
    labels: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudServerType {
    name: String,
    cores: i64,
    cpu_type: String,
    memory: f32,
    disk: i64,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudDatacenter {
    name: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudLocation {
    name: String,
    network_zone: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudPublicNet {
    ipv4: HCloudIp,
    ipv6: HCloudIp,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudIp {
    ip: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudPrivateNet {
    #[serde(rename = "network")]
    id: i64,
    ip: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HCloudImage {
    name: String,
    description: String,
    os_flavor: String,
    os_version: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HCloudMeta {
    pagination: HCloudPagination,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HCloudPagination {
    next_page: i64,
}

fn parse<T: DeserializeOwned>(data: &[u8], what: &str) -> Result<T> {
    from_json(data).map_err(|e| anyhow!("cannot unmarshal {what} from {:?}: {e}", String::from_utf8_lossy(data)))
}

/// The networks and the next page.
fn parse_hcloud_networks_list(data: &[u8]) -> Result<(Vec<HCloudNetwork>, i64)> {
    let resp: HCloudNetworksList = parse(data, "HCloudNetworksList")?;
    Ok((resp.networks, resp.meta.pagination.next_page))
}

fn parse_hcloud_server_list(data: &[u8]) -> Result<(Vec<HCloudServer>, i64)> {
    let resp: HCloudServerList = parse(data, "HCloudServerList")?;
    Ok((resp.servers, resp.meta.pagination.next_page))
}

/// Parses a page into its items and the number of the next page.
type ParsePage<T> = fn(&[u8]) -> Result<(Vec<T>, i64)>;

fn all_pages<T>(client: &Client, what: &str, parse: ParsePage<T>) -> Result<Vec<T>> {
    let mut all = Vec::new();
    let mut page = 1;
    loop {
        let data = client
            .get_api_response(&format!("/v1/{what}?page={page}"))
            .map_err(|e| anyhow!("cannot query hcloud api for {what}: {e:#}"))?;
        let (items, next) = parse(&data)?;
        all.extend(items);
        if next <= page {
            return Ok(all);
        }
        page = next;
    }
}

/// The network of an IPv6 CIDR such as `2001:db8::1/64`, like `net.ParseCIDR`.
fn ipv6_network(cidr: &str) -> Option<String> {
    let (ip, bits) = cidr.split_once('/')?;
    let bits: u32 = bits.parse().ok()?;
    match ip.parse::<IpAddr>().ok()? {
        IpAddr::V4(ip) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            Some(format!("{}/{bits}", std::net::Ipv4Addr::from(u32::from(ip) & mask)))
        }
        IpAddr::V6(ip) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            Some(format!("{}/{bits}", std::net::Ipv6Addr::from(u128::from(ip) & mask)))
        }
        _ => None,
    }
}

fn hcloud_target_labels(server: &HCloudServer, networks: &[HCloudNetwork], port: i64) -> Labels<'static> {
    let mut m = Labels::new(26);
    let ipv4 = &server.public_net.ipv4.ip;
    m.add("__address__", join_host_port(ipv4, port));
    m.add("__meta_hetzner_role", "hcloud");
    m.add("__meta_hetzner_server_id", server.id.to_string());
    m.add("__meta_hetzner_server_name", &server.name);
    m.add("__meta_hetzner_datacenter", &server.datacenter.name);
    m.add("__meta_hetzner_public_ipv4", ipv4);
    if let Some(network) = ipv6_network(&server.public_net.ipv6.ip) {
        m.add("__meta_hetzner_public_ipv6_network", network);
    }
    m.add("__meta_hetzner_server_status", &server.status);
    let (location, server_type) = (&server.location, &server.server_type);
    m.add("__meta_hetzner_hcloud_location", &location.name);
    m.add("__meta_hetzner_hcloud_location_network_zone", &location.network_zone);
    m.add("__meta_hetzner_hcloud_datacenter_location", &location.name);
    m.add("__meta_hetzner_hcloud_datacenter_location_network_zone", &location.network_zone);
    m.add("__meta_hetzner_hcloud_server_type", &server_type.name);
    m.add("__meta_hetzner_hcloud_cpu_cores", server_type.cores.to_string());
    m.add("__meta_hetzner_hcloud_cpu_type", &server_type.cpu_type);
    m.add("__meta_hetzner_hcloud_memory_size_gb", (server_type.memory as i64).to_string());
    m.add("__meta_hetzner_hcloud_disk_size_gb", server_type.disk.to_string());
    if let Some(image) = &server.image {
        m.add("__meta_hetzner_hcloud_image_name", &image.name);
        m.add("__meta_hetzner_hcloud_image_description", &image.description);
        m.add("__meta_hetzner_hcloud_image_os_version", &image.os_version);
        m.add("__meta_hetzner_hcloud_image_os_flavor", &image.os_flavor);
    }
    for private in &server.private_net {
        for network in networks.iter().filter(|n| n.id == private.id) {
            let name = format!("__meta_hetzner_hcloud_private_ipv4_{}", network.name);
            m.add(sanitize_label_name(&name), &private.ip);
        }
    }
    for (key, value) in &server.labels {
        m.add(sanitize_label_name(&format!("__meta_hetzner_hcloud_labelpresent_{key}")), "true");
        m.add(sanitize_label_name(&format!("__meta_hetzner_hcloud_label_{key}")), value);
    }
    m
}

pub(super) fn get_hcloud_server_labels(client: &Client, port: i64) -> Result<Vec<Labels<'static>>> {
    let networks = all_pages(client, "networks", parse_hcloud_networks_list)?;
    let servers = all_pages(client, "servers", parse_hcloud_server_list)?;
    Ok(servers.iter().map(|s| hcloud_target_labels(s, &networks, port)).collect())
}

#[cfg(test)]
#[path = "hcloud_tests.rs"]
mod tests;
