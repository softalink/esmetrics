//! `role: ingress`.
use esm_protocol::promutil::Labels;
use serde::Deserialize;

use super::pod::append_namespace_metadata;
use super::types::ObjectMeta;
use super::watcher::GroupState;

/// <https://kubernetes.io/docs/reference/generated/kubernetes-api/v1.17/#ingress-v1beta1-extensions>
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Ingress {
    pub metadata: ObjectMeta,
    pub spec: IngressSpec,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct IngressSpec {
    pub tls: Vec<IngressTls>,
    pub rules: Vec<IngressRule>,
    #[serde(rename = "ingressClassName")]
    pub ingress_class_name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct IngressTls {
    pub hosts: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct IngressRule {
    pub host: String,
    pub http: HttpIngressRuleValue,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct HttpIngressRuleValue {
    pub paths: Vec<HttpIngressPath>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct HttpIngressPath {
    pub path: String,
}

/// Whether `host` matches `pattern`, which may start with `*.` for one DNS label.
fn matches_host_pattern(pattern: &str, host: &str) -> bool {
    pattern == host
        || pattern.strip_prefix("*.").is_some_and(|suffix| host.split_once('.').is_some_and(|(_, h)| h == suffix))
}

fn ingress_rule_paths(paths: &[HttpIngressPath]) -> Vec<&str> {
    if paths.is_empty() {
        return vec!["/"];
    }
    paths.iter().map(|p| if p.path.is_empty() { "/" } else { p.path.as_str() }).collect()
}

impl Ingress {
    pub fn get_target_labels(&self, gw: &GroupState) -> Vec<Labels<'static>> {
        let mut ms = Vec::new();
        for r in &self.spec.rules {
            let tls = self.spec.tls.iter().flat_map(|t| &t.hosts).any(|p| matches_host_pattern(p, &r.host));
            let scheme = if tls { "https" } else { "http" };
            for path in ingress_rule_paths(&r.http.paths) {
                ms.push(self.path_labels(gw, scheme, &r.host, path));
            }
        }
        ms
    }

    fn path_labels(&self, gw: &GroupState, scheme: &str, host: &str, path: &str) -> Labels<'static> {
        let mut m = Labels::new(16);
        m.add("__address__", host);
        m.add("__meta_kubernetes_namespace", &self.metadata.namespace);
        m.add("__meta_kubernetes_ingress_name", &self.metadata.name);
        m.add("__meta_kubernetes_ingress_scheme", scheme);
        m.add("__meta_kubernetes_ingress_host", host);
        m.add("__meta_kubernetes_ingress_path", path);
        m.add("__meta_kubernetes_ingress_class_name", &self.spec.ingress_class_name);
        append_namespace_metadata(&mut m, gw, &self.metadata.namespace);
        self.metadata.register_labels_and_annotations("__meta_kubernetes_ingress", &mut m);
        m
    }
}

#[cfg(test)]
#[path = "ingress_tests.rs"]
mod tests;
