//! The virtual machines, the scale sets and their network interfaces.
use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use esm_http::url::Url;
use parking_lot::Mutex;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::api::ApiConfig;
use crate::discovery::common::{from_json, from_value};
use crate::redact::redact_url;

/// <https://docs.microsoft.com/en-us/rest/api/compute/virtual-machines/get>
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct VirtualMachine {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub location: String,
    pub properties: VirtualMachineProperties,
    pub tags: BTreeMap<String, String>,
    #[serde(skip)]
    pub scale_set: String,
    #[serde(skip)]
    pub ip_addresses: Vec<VmIpAddress>,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct VmIpAddress {
    pub public_ip: String,
    pub private_ip: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct VirtualMachineProperties {
    pub network_profile: NetworkProfile,
    pub os_profile: OsProfile,
    pub storage_profile: StorageProfile,
    pub hardware_profile: HardwareProfile,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct HardwareProfile {
    #[serde(rename = "vmSize")]
    pub vm_size: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct StorageProfile {
    pub os_disk: OsDisk,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OsDisk {
    pub os_type: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OsProfile {
    pub computer_name: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct NetworkProfile {
    pub network_interfaces: Vec<NetworkInterfaceReference>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct NetworkInterfaceReference {
    pub id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ListApiResponse {
    #[serde(rename = "nextLink")]
    next_link: String,
    value: Vec<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ScaleSet {
    name: String,
    id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NetworkInterface {
    properties: NetworkProperties,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NetworkProperties {
    primary: bool,
    #[serde(rename = "ipConfigurations")]
    ip_configurations: Vec<IpConfiguration>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct IpConfiguration {
    properties: IpProperties,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct IpProperties {
    #[serde(rename = "publicIPAddress")]
    public_ip_address: PublicIpAddress,
    #[serde(rename = "privateIPAddress")]
    private_ip_address: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PublicIpAddress {
    properties: PublicIpProperties,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PublicIpProperties {
    #[serde(rename = "ipAddress")]
    ip_address: String,
}

fn get(api: &ApiConfig, path: &str) -> Result<Vec<u8>> {
    api.client.get_api_response_with_req_params(path, &|req| {
        req.headers.set("Authorization", &format!("Bearer {}", api.auth_token()));
    })
}

/// The objects of the paged list at `path`.
fn list<T: DeserializeOwned>(api: &ApiConfig, path: &str, what: &str) -> Result<Vec<T>> {
    let mut all = Vec::new();
    let mut next = path.to_owned();
    loop {
        let resp =
            get(api, &next).map_err(|e| anyhow!("cannot execute azure api request at {}: {e:#}", redact_url(&next)))?;
        let page: ListApiResponse = from_json(&resp).map_err(|e| {
            anyhow!("cannot parse azure api response of {} bytes obtained from {}: {e}", resp.len(), redact_url(&next))
        })?;
        for mut item in page.value {
            all.push(from_value(&mut item).map_err(|e| anyhow!("cannot parse {what} list API response: {e}"))?);
        }
        if page.next_link.is_empty() {
            return Ok(all);
        }
        // `nextLink` is an absolute URL, but the client takes paths.
        let url = Url::parse(&page.next_link)
            .map_err(|_| anyhow!("cannot parse nextLink of {} bytes from response", page.next_link.len()))?;
        if !url.host.is_empty() && url.hostname() != api.api_server_host {
            bail!("unexpected nextLink host of {} bytes, expecting {:?}", url.hostname().len(), api.api_server_host);
        }
        next = url.request_uri();
    }
}

fn enrich(api: &ApiConfig, vm: &mut VirtualMachine) -> Result<()> {
    let version = if vm.scale_set.is_empty() { "2021-08-01" } else { "2021-03-01" };
    for nic in &vm.properties.network_profile.network_interfaces {
        let path = format!("{}?api-version={version}&$expand=ipConfigurations/publicIPAddress", nic.id);
        let resp =
            get(api, &path).map_err(|e| anyhow!("cannot execute api request at {} :{e:#}", redact_url(&path)))?;
        let nic: NetworkInterface = from_json(&resp)
            .map_err(|e| anyhow!("cannot parse network-interface api response of {} bytes: {e}", resp.len()))?;
        if nic.properties.primary {
            vm.ip_addresses.extend(nic.properties.ip_configurations.into_iter().map(|c| VmIpAddress {
                public_ip: c.properties.public_ip_address.properties.ip_address,
                private_ip: c.properties.private_ip_address,
            }));
        }
    }
    Ok(())
}

/// Fetches the network interfaces of all the machines, many at a time.
fn enrich_network_interfaces(api: &ApiConfig, vms: &mut [VirtualMachine]) -> Result<()> {
    let workers = (esm_runtime::cgroup::available_cpus() * 10).min(vms.len());
    let queue = Mutex::new(vms.iter_mut());
    let failed = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let Some(vm) = queue.lock().next() else { return };
                    if let Err(e) = enrich(api, vm) {
                        failed.lock().get_or_insert(e);
                    }
                }
            });
        }
    });
    failed.into_inner().map_or(Ok(()), Err)
}

pub(super) fn get_virtual_machines(api: &ApiConfig) -> Result<Vec<VirtualMachine>> {
    let mut prefix = format!("/subscriptions/{}", api.subscription_id);
    if !api.resource_group.is_empty() {
        prefix = format!("{prefix}/resourceGroups/{}", api.resource_group);
    }
    let provider = format!("{prefix}/providers/Microsoft.Compute");
    let mut vms: Vec<VirtualMachine> =
        list(api, &format!("{provider}/virtualMachines?api-version=2022-03-01"), "virtualMachine")
            .map_err(|e| anyhow!("cannot list virtual machines: {e:#}"))?;
    let scale_sets: Vec<ScaleSet> =
        list(api, &format!("{provider}/virtualMachineScaleSets?api-version=2022-03-01"), "scaleSet")
            .map_err(|e| anyhow!("cannot list scaleSets: {e:#}"))?;
    for ss in scale_sets {
        let path = format!("{}/virtualMachines?api-version=2022-03-01", ss.id);
        let mut of_set: Vec<VirtualMachine> = list(api, &path, "virtualMachine")
            .map_err(|e| anyhow!("cannot list virtual machines for scaleSets: {e:#}"))?;
        of_set.iter_mut().for_each(|vm| vm.scale_set.clone_from(&ss.name));
        vms.append(&mut of_set);
    }
    enrich_network_interfaces(api, &mut vms)
        .map_err(|e| anyhow!("cannot discover network interfaces for virtual machines: {e:#}"))?;
    Ok(vms)
}
