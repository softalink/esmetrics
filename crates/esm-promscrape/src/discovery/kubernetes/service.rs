//! `role: service`.
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::pod::append_namespace_metadata;
use super::types::ObjectMeta;
use super::watcher::GroupState;
use crate::discoveryutil::join_host_port;

/// <https://kubernetes.io/docs/reference/generated/kubernetes-api/v1.17/#service-v1-core>
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Service {
    pub metadata: ObjectMeta,
    pub spec: ServiceSpec,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ServiceSpec {
    #[serde(rename = "clusterIP")]
    pub cluster_ip: String,
    #[serde(rename = "externalName")]
    pub external_name: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub ports: Vec<ServicePort>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ServicePort {
    pub name: String,
    pub protocol: String,
    pub port: i64,
}

impl Service {
    pub fn get_target_labels(&self, gw: &GroupState) -> Vec<Labels<'static>> {
        let host = format!("{}.{}.svc", self.metadata.name, self.metadata.namespace);
        let target = |sp: &ServicePort| {
            let mut m = Labels::new(24);
            m.add("__address__", join_host_port(&host, sp.port));
            m.add("__meta_kubernetes_service_port_name", &sp.name);
            m.add("__meta_kubernetes_service_port_number", sp.port.to_string());
            m.add("__meta_kubernetes_service_port_protocol", &sp.protocol);
            self.append_common_labels(&mut m, gw);
            m
        };
        self.spec.ports.iter().map(target).collect()
    }

    pub fn append_common_labels(&self, m: &mut Labels, gw: &GroupState) {
        m.add("__meta_kubernetes_namespace", &self.metadata.namespace);
        m.add("__meta_kubernetes_service_name", &self.metadata.name);
        m.add("__meta_kubernetes_service_type", &self.spec.r#type);
        if self.spec.r#type != "ExternalName" {
            m.add("__meta_kubernetes_service_cluster_ip", &self.spec.cluster_ip);
        } else {
            m.add("__meta_kubernetes_service_external_name", &self.spec.external_name);
        }
        append_namespace_metadata(m, gw, &self.metadata.namespace);
        self.metadata.register_labels_and_annotations("__meta_kubernetes_service", m);
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
