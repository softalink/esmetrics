//! `role: endpoints`.
use std::sync::Arc;

use esm_protocol::promutil::Labels;
use esm_runtime::warnf;
use serde::Deserialize;

use super::pod::{Container, Pod, append_namespace_labels};
use super::service::Service;
use super::types::ObjectMeta;
use super::watcher::GroupState;
use crate::discoveryutil::join_host_port;

/// <https://kubernetes.io/docs/reference/generated/kubernetes-api/v1.17/#endpoints-v1-core>
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Endpoints {
    pub metadata: ObjectMeta,
    pub subsets: Vec<EndpointSubset>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct EndpointSubset {
    pub addresses: Vec<EndpointAddress>,
    #[serde(rename = "notReadyAddresses")]
    pub not_ready_addresses: Vec<EndpointAddress>,
    pub ports: Vec<EndpointPort>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct EndpointAddress {
    pub hostname: String,
    pub ip: String,
    #[serde(rename = "nodeName")]
    pub node_name: String,
    #[serde(rename = "targetRef")]
    pub target_ref: ObjectReference,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ObjectReference {
    pub kind: String,
    pub name: String,
    pub namespace: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct EndpointPort {
    #[serde(rename = "appProtocol")]
    pub app_protocol: String,
    pub name: String,
    pub port: i64,
    pub protocol: String,
}

/// The container ports of the pods which already have a target.
#[derive(Default)]
pub(crate) struct PodPortsSeen(Vec<(Arc<Pod>, Vec<i64>)>);

impl PodPortsSeen {
    fn ports(&mut self, pod: &Arc<Pod>) -> &mut Vec<i64> {
        let i = self.0.iter().position(|(p, _)| Arc::ptr_eq(p, pod)).unwrap_or_else(|| {
            self.0.push((Arc::clone(pod), Vec::new()));
            self.0.len() - 1
        });
        &mut self.0[i].1
    }

    /// Adds the labels of the containers of `pod` which listen on `port`; `sidecars_only`
    /// limits the init containers to those which keep running.
    pub fn append_containers(&mut self, m: &mut Labels, pod: &Arc<Pod>, port: i64, sidecars_only: bool) {
        let seen = self.ports(pod);
        let all = pod.spec.containers.iter().map(|c| (c, false));
        let init = pod.spec.init_containers.iter().filter(|c| !sidecars_only || c.restart_policy == "Always");
        for (c, is_init) in all.chain(init.map(|c| (c, true))) {
            if let Some(cp) = c.ports.iter().find(|cp| cp.container_port == port) {
                seen.push(cp.container_port);
                pod.append_container_labels(m, c, Some(cp), is_init);
            }
        }
    }

    /// The targets of the remaining ports of the pods seen, including the sidecars.
    pub fn append_other_ports(
        &self,
        ms: &mut Vec<Labels<'static>>,
        gw: &GroupState,
        svc: Option<&Service>,
        add_labels: impl Fn(&Pod, &mut Labels),
    ) {
        for (pod, seen) in &self.0 {
            let mut append = |c: &Container, is_init: bool| {
                for cp in c.ports.iter().filter(|cp| !seen.contains(&cp.container_port)) {
                    let mut m = Labels::new(32);
                    m.add("__address__", join_host_port(&pod.status.pod_ip, cp.container_port));
                    pod.append_target_ref_labels(&mut m, gw);
                    pod.append_container_labels(&mut m, c, Some(cp), is_init);
                    add_labels(pod, &mut m);
                    if let Some(svc) = svc {
                        svc.append_common_labels(&mut m, gw);
                    }
                    m.remove_duplicates();
                    ms.push(m);
                }
            };
            pod.spec.containers.iter().for_each(|c| append(c, false));
            pod.spec.init_containers.iter().filter(|c| c.restart_policy == "Always").for_each(|c| append(c, true));
        }
    }
}

impl Endpoints {
    pub fn get_target_labels(&self, gw: &GroupState) -> Vec<Labels<'static>> {
        let svc = gw.service(&self.metadata.namespace, &self.metadata.name);
        let mut seen = PodPortsSeen::default();
        let mut ms = Vec::new();
        for ess in &self.subsets {
            for epp in &ess.ports {
                for (addresses, ready) in [(&ess.addresses, "true"), (&ess.not_ready_addresses, "false")] {
                    for ea in addresses {
                        let pod = (!ea.target_ref.name.is_empty())
                            .then(|| gw.pod(&ea.target_ref.namespace, &ea.target_ref.name))
                            .flatten();
                        let mut m = self.address_labels(ea, epp, ready);
                        if let Some(svc) = svc {
                            svc.append_common_labels(&mut m, gw);
                        }
                        self.metadata.register_labels_and_annotations("__meta_kubernetes_endpoints", &mut m);
                        if ea.target_ref.kind == "Pod"
                            && let Some(pod) = pod
                        {
                            append_namespace_labels(&mut m, gw, &self.metadata.namespace);
                            pod.append_target_ref_labels(&mut m, gw);
                            seen.append_containers(&mut m, pod, epp.port, true);
                        }
                        m.remove_duplicates();
                        ms.push(m);
                    }
                }
            }
        }
        let over_capacity = self.metadata.annotations.get("endpoints.kubernetes.io/over-capacity");
        match over_capacity.map(String::as_str) {
            Some("truncated") => warnf!(
                "the number of targets for \"role: endpoints\" {:?} exceeds 1000 and has been truncated; please use \"role: endpointslice\" instead",
                self.metadata.key()
            ),
            Some("warning") => warnf!(
                "the number of targets for \"role: endpoints\" {:?} exceeds 1000 and will be truncated in the next k8s releases; please use \"role: endpointslice\" instead",
                self.metadata.key()
            ),
            _ => {}
        }
        seen.append_other_ports(&mut ms, gw, svc, |pod, m| pod.append_endpoint_labels(m, gw, self));
        ms
    }

    fn address_labels(&self, ea: &EndpointAddress, epp: &EndpointPort, ready: &str) -> Labels<'static> {
        let mut m = Labels::new(32);
        m.add("__address__", join_host_port(&ea.ip, epp.port));
        m.add("__meta_kubernetes_namespace", &self.metadata.namespace);
        m.add("__meta_kubernetes_endpoints_name", &self.metadata.name);
        m.add("__meta_kubernetes_endpoint_ready", ready);
        m.add("__meta_kubernetes_endpoint_port_name", &epp.name);
        m.add("__meta_kubernetes_endpoint_port_protocol", &epp.protocol);
        if !ea.target_ref.kind.is_empty() {
            m.add("__meta_kubernetes_endpoint_address_target_kind", &ea.target_ref.kind);
            m.add("__meta_kubernetes_endpoint_address_target_name", &ea.target_ref.name);
        }
        if !ea.node_name.is_empty() {
            m.add("__meta_kubernetes_endpoint_node_name", &ea.node_name);
        }
        if !ea.hostname.is_empty() {
            m.add("__meta_kubernetes_endpoint_hostname", &ea.hostname);
        }
        m
    }
}

#[cfg(test)]
#[path = "endpoints_tests.rs"]
mod tests;
