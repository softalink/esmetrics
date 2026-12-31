//! `lib/promscrape/discovery/azure`.
mod api;
mod machine;

use std::time::Duration;

use anyhow::Result;
use esm_http::promauth::{Secret, yaml};
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::api::{ApiConfig, new_api_config};
use self::machine::{VirtualMachine, get_virtual_machines};
use super::common::{HttpSettings, finish, int, opt_secret, opt_string, put_str, register, secret_or_null};
use super::lazy::Lazy;
use crate::discoveryutil::{ConfigKey, join_host_port, sanitize_label_name};
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.azureSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in Azure. This works only if azure_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#azure_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#azure_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    environment: String,
    authentication_method: String,
    subscription_id: String,
    tenant_id: String,
    client_id: String,
    client_secret: Option<Secret>,
    resource_group: String,
    port: i64,
    settings: HttpSettings,
}

fn append_machine_labels(vms: &[VirtualMachine], port: i64, sdc: &SdConfig) -> Vec<Labels<'static>> {
    let mut ms = Vec::with_capacity(vms.len());
    for vm in vms {
        for ips in vm.ip_addresses.iter().filter(|ips| !ips.private_ip.is_empty()) {
            let mut m = Labels::new(16);
            m.add("__address__", join_host_port(&ips.private_ip, port));
            m.add("__meta_azure_subscription_id", &sdc.subscription_id);
            m.add("__meta_azure_machine_id", &vm.id);
            m.add("__meta_azure_machine_name", &vm.name);
            m.add("__meta_azure_machine_location", &vm.location);
            m.add("__meta_azure_machine_private_ip", &ips.private_ip);
            if !sdc.tenant_id.is_empty() {
                m.add("__meta_azure_tenant_id", &sdc.tenant_id);
            }
            if let Some(group) = vm.id.split('/').nth(4) {
                m.add("__meta_azure_machine_resource_group", group);
            }
            let p = &vm.properties;
            for (name, value) in [
                ("__meta_azure_machine_os_type", &p.storage_profile.os_disk.os_type),
                ("__meta_azure_machine_computer_name", &p.os_profile.computer_name),
                ("__meta_azure_machine_public_ip", &ips.public_ip),
                ("__meta_azure_machine_scale_set", &vm.scale_set),
                ("__meta_azure_machine_size", &p.hardware_profile.vm_size),
            ] {
                if !value.is_empty() {
                    m.add(name, value);
                }
            }
            for (k, v) in &vm.tags {
                m.add(sanitize_label_name(&format!("__meta_azure_machine_tag_{k}")), v);
            }
            ms.push(m);
        }
    }
    ms
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "azure.SDConfig", |key, v| {
            let string = match key {
                "environment" => &mut c.environment,
                "authentication_method" => &mut c.authentication_method,
                "subscription_id" => &mut c.subscription_id,
                "tenant_id" => &mut c.tenant_id,
                "client_id" => &mut c.client_id,
                "resource_group" => &mut c.resource_group,
                _ => {
                    match key {
                        "client_secret" => c.client_secret = opt_secret(v, key)?,
                        "port" => c.port = int(v, key)?,
                        _ => return c.settings.set_yaml_field(key, v),
                    }
                    return Ok(true);
                }
            };
            *string = opt_string(v, key)?.unwrap_or_default();
            Ok(true)
        })?;
        Ok(c)
    }
}

impl Lazy for SdConfig {
    type Api = ApiConfig;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, base_dir: &str) -> Result<ApiConfig> {
        new_api_config(self, base_dir)
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        Ok(append_machine_labels(&get_virtual_machines(api)?, api.port, self))
    }

    fn stop(api: &ApiConfig) {
        api.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "environment", &self.environment);
        put_str(&mut h, "authentication_method", &self.authentication_method);
        put(&mut h, "subscription_id", text(self.subscription_id.as_str()));
        put_str(&mut h, "tenant_id", &self.tenant_id);
        put_str(&mut h, "client_id", &self.client_id);
        if self.client_secret.is_some() {
            put(&mut h, "client_secret", secret_or_null(&self.client_secret));
        }
        put_str(&mut h, "resource_group", &self.resource_group);
        put(&mut h, "port", plain(self.port));
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("azure_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
