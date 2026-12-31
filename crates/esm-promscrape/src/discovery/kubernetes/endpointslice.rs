//! `role: endpointslice`.
use std::collections::BTreeMap;

use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::endpoints::{EndpointPort, ObjectReference, PodPortsSeen};
use super::pod::append_namespace_labels;
use super::types::ObjectMeta;
use super::watcher::GroupState;
use crate::discoveryutil::{join_host_port, sanitize_label_name};

/// <https://kubernetes.io/docs/reference/generated/kubernetes-api/v1.21/#endpointslice-v1-discovery-k8s-io>
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct EndpointSlice {
    pub metadata: ObjectMeta,
    pub endpoints: Vec<Endpoint>,
    #[serde(rename = "addressType")]
    pub address_type: String,
    pub ports: Vec<EndpointPort>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Endpoint {
    pub addresses: Vec<String>,
    pub conditions: EndpointConditions,
    pub hostname: String,
    #[serde(rename = "targetRef")]
    pub target_ref: ObjectReference,
    pub topology: BTreeMap<String, String>,
    #[serde(rename = "nodeName")]
    pub node_name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct EndpointConditions {
    pub ready: bool,
    pub serving: bool,
    pub terminating: bool,
}

impl EndpointSlice {
    pub fn get_target_labels(&self, gw: &GroupState) -> Vec<Labels<'static>> {
        let svc_name = self.metadata.labels.get("kubernetes.io/service-name").map_or("", String::as_str);
        let svc = gw.service(&self.metadata.namespace, svc_name);
        let mut seen = PodPortsSeen::default();
        let mut ms = Vec::new();
        for ea in &self.endpoints {
            let pod = gw.pod(&ea.target_ref.namespace, &ea.target_ref.name);
            for epp in &self.ports {
                for addr in &ea.addresses {
                    let mut m = self.address_labels(addr, ea, epp);
                    if let Some(svc) = svc {
                        svc.append_common_labels(&mut m, gw);
                    }
                    self.metadata.register_labels_and_annotations("__meta_kubernetes_endpointslice", &mut m);
                    if ea.target_ref.kind == "Pod"
                        && let Some(pod) = pod
                    {
                        append_namespace_labels(&mut m, gw, &self.metadata.namespace);
                        pod.append_target_ref_labels(&mut m, gw);
                        seen.append_containers(&mut m, pod, epp.port, false);
                    }
                    m.remove_duplicates();
                    ms.push(m);
                }
            }
        }
        seen.append_other_ports(&mut ms, gw, svc, |pod, m| pod.append_endpoint_slice_labels(m, gw, self));
        ms
    }

    fn address_labels(&self, addr: &str, ea: &Endpoint, epp: &EndpointPort) -> Labels<'static> {
        let mut m = Labels::new(32);
        m.add("__address__", join_host_port(addr, epp.port));
        m.add("__meta_kubernetes_namespace", &self.metadata.namespace);
        m.add("__meta_kubernetes_endpointslice_name", &self.metadata.name);
        m.add("__meta_kubernetes_endpointslice_address_type", &self.address_type);
        let c = &ea.conditions;
        m.add("__meta_kubernetes_endpointslice_endpoint_conditions_ready", c.ready.to_string());
        m.add("__meta_kubernetes_endpointslice_endpoint_conditions_serving", c.serving.to_string());
        m.add("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", c.terminating.to_string());
        m.add("__meta_kubernetes_endpointslice_port_name", &epp.name);
        m.add("__meta_kubernetes_endpointslice_port_protocol", &epp.protocol);
        m.add("__meta_kubernetes_endpointslice_port", epp.port.to_string());
        if !epp.app_protocol.is_empty() {
            m.add("__meta_kubernetes_endpointslice_port_app_protocol", &epp.app_protocol);
        }
        if !ea.target_ref.kind.is_empty() {
            m.add("__meta_kubernetes_endpointslice_address_target_kind", &ea.target_ref.kind);
            m.add("__meta_kubernetes_endpointslice_address_target_name", &ea.target_ref.name);
        }
        if !ea.hostname.is_empty() {
            m.add("__meta_kubernetes_endpointslice_endpoint_hostname", &ea.hostname);
        }
        if !ea.node_name.is_empty() {
            m.add("__meta_kubernetes_endpointslice_endpoint_node_name", &ea.node_name);
        }
        for (k, v) in &ea.topology {
            let name = |prefix: &str| sanitize_label_name(&format!("{prefix}{k}"));
            m.add(name("__meta_kubernetes_endpointslice_endpoint_topology_"), v);
            m.add(name("__meta_kubernetes_endpointslice_endpoint_topology_present_"), "true");
        }
        m
    }
}

#[cfg(test)]
#[path = "endpointslice_tests.rs"]
mod tests;
