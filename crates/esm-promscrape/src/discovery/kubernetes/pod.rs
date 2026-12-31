//! `role: pod`.
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::endpoints::Endpoints;
use super::endpointslice::EndpointSlice;
use super::types::{ObjectMeta, OwnerReference};
use super::watcher::GroupState;
use crate::discoveryutil::{escape_ipv6_host, is_ipv6_host, join_host_port};

/// <https://kubernetes.io/docs/reference/generated/kubernetes-api/v1.17/#pod-v1-core>
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Pod {
    pub metadata: ObjectMeta,
    pub spec: PodSpec,
    pub status: PodStatus,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct PodSpec {
    #[serde(rename = "nodeName")]
    pub node_name: String,
    pub containers: Vec<Container>,
    #[serde(rename = "initContainers")]
    pub init_containers: Vec<Container>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Container {
    pub name: String,
    pub image: String,
    pub ports: Vec<ContainerPort>,
    #[serde(rename = "restartPolicy")]
    pub restart_policy: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ContainerPort {
    pub name: String,
    #[serde(rename = "containerPort")]
    pub container_port: i64,
    pub protocol: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct PodStatus {
    pub phase: String,
    #[serde(rename = "podIP")]
    pub pod_ip: String,
    #[serde(rename = "hostIP")]
    pub host_ip: String,
    pub conditions: Vec<PodCondition>,
    #[serde(rename = "containerStatuses")]
    pub container_statuses: Vec<ContainerStatus>,
    #[serde(rename = "initContainerStatuses")]
    pub init_container_statuses: Vec<ContainerStatus>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct PodCondition {
    #[serde(rename = "type")]
    pub r#type: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ContainerStatus {
    pub name: String,
    #[serde(rename = "containerID")]
    pub container_id: String,
    pub state: ContainerState,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ContainerState {
    pub terminated: Option<ContainerStateTerminated>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ContainerStateTerminated {
    #[serde(rename = "exitCode")]
    pub exit_code: i64,
}

/// Adds the labels of the namespace `namespace`.
pub(crate) fn append_namespace_labels(m: &mut Labels, gw: &GroupState, namespace: &str) {
    append_namespace_metadata(m, gw, namespace);
    m.add("__meta_kubernetes_namespace", namespace);
}

pub(crate) fn append_namespace_metadata(m: &mut Labels, gw: &GroupState, namespace: &str) {
    if gw.attach_namespace_metadata
        && let Some(ns) = gw.namespace(namespace)
    {
        ns.metadata.register_labels_and_annotations("__meta_kubernetes_namespace", m);
    }
}

fn pod_controller(owners: &[OwnerReference]) -> Option<&OwnerReference> {
    owners.iter().find(|o| o.controller)
}

fn pod_ready_status(conditions: &[PodCondition]) -> String {
    conditions.iter().find(|c| c.r#type == "Ready").map_or_else(|| "unknown".to_owned(), |c| c.status.to_lowercase())
}

impl Pod {
    fn container_status(&self, container: &str, is_init: bool) -> Option<&ContainerStatus> {
        let css = if is_init { &self.status.init_container_statuses } else { &self.status.container_statuses };
        css.iter().find(|cs| cs.name == container)
    }

    pub fn get_target_labels(&self, gw: &GroupState) -> Vec<Labels<'static>> {
        let mut ms = Vec::new();
        if self.status.pod_ip.is_empty() || matches!(self.status.phase.as_str(), "Succeeded" | "Failed") {
            return ms;
        }
        self.append_pod_labels(&mut ms, gw, &self.spec.containers, false);
        self.append_pod_labels(&mut ms, gw, &self.spec.init_containers, true);
        ms
    }

    fn append_pod_labels(&self, ms: &mut Vec<Labels<'static>>, gw: &GroupState, cs: &[Container], is_init: bool) {
        for c in cs {
            if self.container_status(&c.name, is_init).is_some_and(|s| s.state.terminated.is_some()) {
                continue;
            }
            for cp in &c.ports {
                ms.push(self.container_labels(gw, c, Some(cp), is_init));
            }
            if c.ports.is_empty() {
                ms.push(self.container_labels(gw, c, None, is_init));
            }
        }
    }

    fn container_labels(
        &self,
        gw: &GroupState,
        c: &Container,
        cp: Option<&ContainerPort>,
        is_init: bool,
    ) -> Labels<'static> {
        let ip = &self.status.pod_ip;
        let addr = match cp {
            Some(cp) => join_host_port(ip, cp.container_port),
            None if is_ipv6_host(ip) => escape_ipv6_host(ip),
            None => ip.clone(),
        };
        let mut m = Labels::new(32);
        m.add("__address__", addr);
        let container_id = self.container_status(&c.name, is_init).map_or("", |s| &s.container_id);
        if !container_id.is_empty() {
            m.add("__meta_kubernetes_pod_container_id", container_id);
        }
        append_namespace_labels(&mut m, gw, &self.metadata.namespace);
        self.append_target_ref_labels(&mut m, gw);
        self.append_container_labels(&mut m, c, cp, is_init);
        m
    }

    pub fn append_container_labels(&self, m: &mut Labels, c: &Container, cp: Option<&ContainerPort>, is_init: bool) {
        m.add("__meta_kubernetes_pod_container_image", &c.image);
        m.add("__meta_kubernetes_pod_container_name", &c.name);
        m.add("__meta_kubernetes_pod_container_init", if is_init { "true" } else { "false" });
        if let Some(cp) = cp {
            m.add("__meta_kubernetes_pod_container_port_name", &cp.name);
            m.add("__meta_kubernetes_pod_container_port_number", cp.container_port.to_string());
            m.add("__meta_kubernetes_pod_container_port_protocol", &cp.protocol);
        }
    }

    pub fn append_endpoint_labels(&self, m: &mut Labels, gw: &GroupState, eps: &Endpoints) {
        append_namespace_labels(m, gw, &eps.metadata.namespace);
        m.add("__meta_kubernetes_endpoints_name", &eps.metadata.name);
        m.add("__meta_kubernetes_endpoint_address_target_kind", "Pod");
        m.add("__meta_kubernetes_endpoint_address_target_name", &self.metadata.name);
        eps.metadata.register_labels_and_annotations("__meta_kubernetes_endpoints", m);
    }

    pub fn append_endpoint_slice_labels(&self, m: &mut Labels, gw: &GroupState, eps: &EndpointSlice) {
        append_namespace_labels(m, gw, &eps.metadata.namespace);
        m.add("__meta_kubernetes_endpointslice_name", &eps.metadata.name);
        m.add("__meta_kubernetes_endpointslice_address_target_kind", "Pod");
        m.add("__meta_kubernetes_endpointslice_address_target_name", &self.metadata.name);
        m.add("__meta_kubernetes_endpointslice_address_type", &eps.address_type);
        eps.metadata.register_labels_and_annotations("__meta_kubernetes_endpointslice", m);
    }

    pub fn append_target_ref_labels(&self, m: &mut Labels, gw: &GroupState) {
        if gw.attach_node_metadata {
            m.add("__meta_kubernetes_node_name", &self.spec.node_name);
            if let Some(n) = gw.node(&self.spec.node_name) {
                n.metadata.register_labels_and_annotations("__meta_kubernetes_node", m);
            }
        }
        m.add("__meta_kubernetes_pod_name", &self.metadata.name);
        m.add("__meta_kubernetes_pod_ip", &self.status.pod_ip);
        m.add("__meta_kubernetes_pod_ready", pod_ready_status(&self.status.conditions));
        m.add("__meta_kubernetes_pod_phase", &self.status.phase);
        m.add("__meta_kubernetes_pod_node_name", &self.spec.node_name);
        m.add("__meta_kubernetes_pod_host_ip", &self.status.host_ip);
        m.add("__meta_kubernetes_pod_uid", &self.metadata.uid);
        if let Some(pc) = pod_controller(&self.metadata.owner_references) {
            if !pc.kind.is_empty() {
                m.add("__meta_kubernetes_pod_controller_kind", &pc.kind);
            }
            if !pc.name.is_empty() {
                m.add("__meta_kubernetes_pod_controller_name", &pc.name);
            }
        }
        self.metadata.register_labels_and_annotations("__meta_kubernetes_pod", m);
    }
}

#[cfg(test)]
#[path = "pod_tests.rs"]
mod tests;
