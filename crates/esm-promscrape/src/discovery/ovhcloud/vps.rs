//! `/vps`.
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
struct VpsModel {
    #[serde(rename = "maximumAdditionnalIp")]
    maximum_additional_ip: i64,
    offer: String,
    datacenter: Vec<String>,
    vcore: i64,
    version: String,
    name: String,
    disk: i64,
    memory: i64,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct VirtualPrivateServer {
    #[serde(skip)]
    ips: Vec<IpAddr>,
    zone: String,
    model: VpsModel,
    display_name: String,
    cluster: String,
    state: String,
    name: String,
    netboot_mode: String,
    memory_limit: i64,
    offer_type: String,
    vcore: i64,
}

fn get_details(api: &ApiConfig, name: &str) -> Result<VirtualPrivateServer> {
    let path = format!("/vps/{}", query_escape(name));
    let mut server: VirtualPrivateServer = get_signed(api, &path)?;
    let ips: Vec<String> = get_signed(api, &format!("{path}/ips"))?;
    server.ips = parse_ip_list(&ips)?;
    Ok(server)
}

fn labels(server: &VirtualPrivateServer) -> Labels<'static> {
    let (ipv4, ipv6) = ip_texts(&server.ips);
    let model = &server.model;
    let mut m = Labels::new(21);
    m.add("__address__", if ipv4.is_empty() { &ipv6 } else { &ipv4 });
    m.add("instance", &server.name);
    m.add("__meta_ovhcloud_vps_offer", &model.offer);
    m.add("__meta_ovhcloud_vps_datacenter", format!("[{}]", model.datacenter.join(" ")));
    m.add("__meta_ovhcloud_vps_model_vcore", model.vcore.to_string());
    m.add("__meta_ovhcloud_vps_maximum_additional_ip", model.maximum_additional_ip.to_string());
    m.add("__meta_ovhcloud_vps_version", &model.version);
    m.add("__meta_ovhcloud_vps_model_name", &model.name);
    m.add("__meta_ovhcloud_vps_disk", model.disk.to_string());
    m.add("__meta_ovhcloud_vps_memory", model.memory.to_string());
    m.add("__meta_ovhcloud_vps_zone", &server.zone);
    m.add("__meta_ovhcloud_vps_display_name", &server.display_name);
    m.add("__meta_ovhcloud_vps_cluster", &server.cluster);
    m.add("__meta_ovhcloud_vps_state", &server.state);
    m.add("__meta_ovhcloud_vps_name", &server.name);
    m.add("__meta_ovhcloud_vps_netboot_mode", &server.netboot_mode);
    m.add("__meta_ovhcloud_vps_memory_limit", server.memory_limit.to_string());
    m.add("__meta_ovhcloud_vps_offer_type", &server.offer_type);
    m.add("__meta_ovhcloud_vps_vcore", server.vcore.to_string());
    m.add("__meta_ovhcloud_vps_ipv4", &ipv4);
    m.add("__meta_ovhcloud_vps_ipv6", &ipv6);
    m
}

pub(super) fn get_vps_labels(api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
    let names: Vec<String> = get_signed(api, "/vps")?;
    let details = |name: &String| {
        get_details(api, name).map_err(|e| errorf!("getVPSDetails for {} failed, err: {:#}", name, e)).ok()
    };
    Ok(names.iter().filter_map(details).map(|s| labels(&s)).collect())
}
