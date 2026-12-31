//! <https://cloud.yandex.com/en-ru/docs/compute/api-ref/Instance/list>
use std::collections::BTreeMap;

use anyhow::Result;
use esm_http::url::query_escape;
use esm_protocol::promutil::Labels;
use esm_runtime::infof;
use serde::Deserialize;

use super::api::{ApiConfig, Page};
use crate::discoveryutil::sanitize_label_name;

macro_rules! page {
    ($page:ident, $item:ty, $field:ident) => {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct $page {
            $field: Vec<$item>,
            #[serde(rename = "nextPageToken")]
            next_page_token: String,
        }

        impl Page for $page {
            type Item = $item;
            fn into_parts(self) -> (Vec<$item>, String) {
                (self.$field, self.next_page_token)
            }
        }
    };
}
page!(InstancesPage, Instance, instances);
page!(FoldersPage, Resource, folders);
page!(CloudsPage, Resource, clouds);
page!(OrganizationsPage, Resource, organizations);

/// An organization, a cloud or a folder.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Resource {
    id: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Instance {
    pub id: String,
    pub name: String,
    pub fqdn: String,
    pub status: String,
    #[serde(rename = "folderId")]
    pub folder_id: String,
    pub platform_id: String,
    pub resources: Resources,
    pub network_interfaces: Vec<NetworkInterface>,
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Resources {
    pub cores: String,
    pub core_fraction: String,
    pub memory: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct NetworkInterface {
    pub index: String,
    pub mac_address: String,
    pub subnet_id: String,
    pub primary_v4_address: PrimaryV4Address,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct PrimaryV4Address {
    pub address: String,
    pub one_to_one_nat: OneToOneNat,
    pub dns_records: Vec<DnsRecord>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OneToOneNat {
    pub address: String,
    pub ip_version: String,
    pub dns_records: Vec<DnsRecord>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DnsRecord {
    pub fqdn: String,
    pub dns_zone_id: String,
    pub ttl: String,
    pub ptr: bool,
}

/// The folders of all the clouds of all the organizations.
fn all_folder_ids(api: &ApiConfig) -> Result<Vec<String>> {
    let url = format!("{}/organization-manager/v1/organizations", api.endpoint("organization-manager"));
    let mut organizations: Vec<String> =
        api.get_all_pages::<OrganizationsPage>(&url, "organizations")?.into_iter().map(|o| o.id).collect();
    if organizations.is_empty() {
        organizations.push(String::new());
    }
    let resource_manager = api.endpoint("resource-manager");
    let mut folders = Vec::new();
    let mut clouds = Vec::new();
    for org in organizations {
        let mut url = format!("{resource_manager}/resource-manager/v1/clouds");
        if !org.is_empty() {
            url = format!("{url}?organizationId={}", query_escape(&org));
        }
        clouds.extend(api.get_all_pages::<CloudsPage>(&url, "clouds")?);
    }
    for cloud in clouds {
        let url = format!("{resource_manager}/resource-manager/v1/folders?cloudId={}", query_escape(&cloud.id));
        folders.extend(api.get_all_pages::<FoldersPage>(&url, "folders")?.into_iter().map(|f| f.id));
    }
    Ok(folders)
}

pub(super) fn get_instances_labels(api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
    let folder_ids = if api.folder_ids.is_empty() { all_folder_ids(api)? } else { api.folder_ids.clone() };
    let mut instances = Vec::new();
    for folder_id in folder_ids {
        let url = format!("{}/compute/v1/instances?folderId={}", api.endpoint("compute"), query_escape(&folder_id));
        instances.extend(api.get_all_pages::<InstancesPage>(&url, "instances")?);
    }
    infof!("yandexcloud_sd: collected {} instances", instances.len());
    Ok(add_instance_labels(&instances))
}

pub(super) fn add_instance_labels(instances: &[Instance]) -> Vec<Labels<'static>> {
    let labels = |server: &Instance| {
        let mut m = Labels::new(24);
        m.add("__address__", &server.fqdn);
        m.add("__meta_yandexcloud_instance_name", &server.name);
        m.add("__meta_yandexcloud_instance_fqdn", &server.fqdn);
        m.add("__meta_yandexcloud_instance_id", &server.id);
        m.add("__meta_yandexcloud_instance_status", &server.status);
        m.add("__meta_yandexcloud_instance_platform_id", &server.platform_id);
        m.add("__meta_yandexcloud_instance_resources_cores", &server.resources.cores);
        m.add("__meta_yandexcloud_instance_resources_core_fraction", &server.resources.core_fraction);
        m.add("__meta_yandexcloud_instance_resources_memory", &server.resources.memory);
        m.add("__meta_yandexcloud_folder_id", &server.folder_id);
        for (k, v) in &server.labels {
            m.add(sanitize_label_name(&format!("__meta_yandexcloud_instance_label_{k}")), v);
        }
        for ni in &server.network_interfaces {
            let address = &ni.primary_v4_address;
            m.add(format!("__meta_yandexcloud_instance_private_ip_{}", ni.index), &address.address);
            if !address.one_to_one_nat.address.is_empty() {
                let name = format!("__meta_yandexcloud_instance_public_ip_{}", ni.index);
                m.add(name, &address.one_to_one_nat.address);
            }
            for (j, record) in address.dns_records.iter().enumerate() {
                m.add(format!("__meta_yandexcloud_instance_private_dns_{j}"), &record.fqdn);
            }
            for (j, record) in address.one_to_one_nat.dns_records.iter().enumerate() {
                m.add(format!("__meta_yandexcloud_instance_public_dns_{j}"), &record.fqdn);
            }
        }
        m
    };
    instances.iter().map(labels).collect()
}
