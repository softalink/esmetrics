//! `/dedicated/server`.
use std::net::IpAddr;

use anyhow::Result;
use esm_http::url::query_escape;
use esm_protocol::promutil::Labels;
use esm_runtime::errorf;
use serde::Deserialize;

use super::ApiConfig;
use super::common::{get_signed, ip_texts, parse_ip_list};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct DedicatedServer {
    state: String,
    #[serde(skip)]
    ips: Vec<IpAddr>,
    commercial_range: String,
    link_speed: i64,
    rack: String,
    no_intervention: bool,
    os: String,
    support_level: String,
    server_id: i64,
    reverse: String,
    datacenter: String,
    name: String,
}

fn get_details(api: &ApiConfig, name: &str) -> Result<DedicatedServer> {
    let path = format!("/dedicated/server/{}", query_escape(name));
    let mut server: DedicatedServer = get_signed(api, &path)?;
    let ips: Vec<String> = get_signed(api, &format!("{path}/ips"))?;
    server.ips = parse_ip_list(&ips)?;
    Ok(server)
}

fn labels(server: &DedicatedServer) -> Labels<'static> {
    let (ipv4, ipv6) = ip_texts(&server.ips);
    let mut m = Labels::new(15);
    m.add("__address__", if ipv4.is_empty() { &ipv6 } else { &ipv4 });
    m.add("instance", &server.name);
    m.add("__meta_ovhcloud_dedicated_server_state", &server.state);
    m.add("__meta_ovhcloud_dedicated_server_commercial_range", &server.commercial_range);
    m.add("__meta_ovhcloud_dedicated_server_link_speed", server.link_speed.to_string());
    m.add("__meta_ovhcloud_dedicated_server_rack", &server.rack);
    m.add("__meta_ovhcloud_dedicated_server_no_intervention", server.no_intervention.to_string());
    m.add("__meta_ovhcloud_dedicated_server_os", &server.os);
    m.add("__meta_ovhcloud_dedicated_server_support_level", &server.support_level);
    m.add("__meta_ovhcloud_dedicated_server_server_id", server.server_id.to_string());
    m.add("__meta_ovhcloud_dedicated_server_reverse", &server.reverse);
    m.add("__meta_ovhcloud_dedicated_server_datacenter", &server.datacenter);
    m.add("__meta_ovhcloud_dedicated_server_name", &server.name);
    m.add("__meta_ovhcloud_dedicated_server_ipv4", &ipv4);
    m.add("__meta_ovhcloud_dedicated_server_ipv6", &ipv6);
    m
}

pub(super) fn get_dedicated_server_labels(api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
    let names: Vec<String> = get_signed(api, "/dedicated/server")?;
    let details = |name: &String| {
        get_details(api, name).map_err(|e| errorf!("getDedicatedServerDetails for {} failed, err: {:#}", name, e)).ok()
    };
    Ok(names.iter().filter_map(details).map(|s| labels(&s)).collect())
}
