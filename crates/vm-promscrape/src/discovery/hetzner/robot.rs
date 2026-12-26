//! <https://robot.hetzner.com/doc/webservice/en.html#server>
use std::net::IpAddr;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use vm_protocol::promutil::Labels;

use crate::discovery::common::from_json;
use crate::discoveryutil::{Client, join_host_port};

#[derive(Default, Deserialize)]
#[serde(default)]
struct RobotServerEntry {
    server: RobotServer,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct RobotServer {
    server_ip: String,
    #[serde(rename = "server_ipv6_net")]
    server_ipv6: String,
    server_number: i64,
    server_name: String,
    dc: String,
    status: String,
    product: String,
    #[serde(rename = "cancelled")]
    canceled: bool,
    subnet: Vec<RobotSubnet>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct RobotSubnet {
    ip: String,
    mask: String,
}

fn parse_robot_servers(data: &[u8]) -> Result<Vec<RobotServer>> {
    let entries: Vec<RobotServerEntry> = from_json(data)
        .map_err(|e| anyhow!("cannot unmarshal RobotServer list from {:?}: {e}", String::from_utf8_lossy(data)))?;
    Ok(entries.into_iter().map(|e| e.server).collect())
}

fn robot_target_labels(server: &RobotServer, port: i64) -> Labels<'static> {
    let mut m = Labels::new(17);
    m.add("__address__", join_host_port(&server.server_ip, port));
    m.add("__meta_hetzner_role", "robot");
    m.add("__meta_hetzner_server_id", server.server_number.to_string());
    m.add("__meta_hetzner_server_name", &server.server_name);
    m.add("__meta_hetzner_datacenter", server.dc.to_lowercase());
    m.add("__meta_hetzner_robot_datacenter", server.dc.to_lowercase());
    m.add("__meta_hetzner_public_ipv4", &server.server_ip);
    // Go takes the first subnet which is not an IPv4 address.
    let is_v4 = |ip: &str| ip.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_ipv4());
    if let Some(s) = server.subnet.iter().find(|s| !is_v4(&s.ip)) {
        m.add("__meta_hetzner_public_ipv6_network", format!("{}/{}", s.ip, s.mask));
    }
    m.add("__meta_hetzner_server_status", &server.status);
    m.add("__meta_hetzner_robot_product", &server.product);
    m.add("__meta_hetzner_robot_cancelled", server.canceled.to_string());
    m
}

pub(super) fn get_robot_server_labels(client: &Client, port: i64) -> Result<Vec<Labels<'static>>> {
    let data =
        client.get_api_response("/server").map_err(|e| anyhow!("cannot query hetzner robot api for servers: {e:#}"))?;
    Ok(parse_robot_servers(&data)?.iter().map(|s| robot_target_labels(s, port)).collect())
}

#[cfg(test)]
#[path = "robot_tests.rs"]
mod tests;
