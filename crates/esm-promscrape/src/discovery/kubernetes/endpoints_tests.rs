#![allow(clippy::needless_update)] // Struct literals converted from Go.
use crate::discovery::kubernetes::testutil::{are_equal_labelss, sorted_labelss};
use crate::discovery::kubernetes::types::parse_list;
use crate::discovery::testutil::labels;
use std::collections::BTreeMap;

use super::*;
use crate::discovery::kubernetes::endpoints::{EndpointPort, ObjectReference};
use crate::discovery::kubernetes::namespace::{Namespace, NamespaceStatus};
use crate::discovery::kubernetes::node::Node;
use crate::discovery::kubernetes::pod::{Container, ContainerPort, Pod, PodSpec, PodStatus};
use crate::discovery::kubernetes::service::Service;
use crate::discovery::kubernetes::service::{ServicePort, ServiceSpec};
use crate::discovery::kubernetes::testutil::{check_namespace_labels, gw_of, gw_with_pod_in_other_namespace, map};
use crate::discovery::kubernetes::types::{Object, ObjectMeta};
use std::sync::Arc;

#[test]
fn parse_endpoints_list_failure() {
    let f = |s: &str| {
        assert!(parse_list::<Endpoints>(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    };
    f("");
    f("[1,23]");
    f(r#"{"items":[{"metadata":1}]}"#);
    f(r#"{"items":[{"metadata":{"labels":[1]}}]}"#);
}

#[test]
fn parse_endpoints_list_success() {
    let data = r#"
{
  "kind": "EndpointsList",
  "apiVersion": "v1",
  "metadata": {
    "selfLink": "/api/v1/endpoints",
    "resourceVersion": "128055"
  },
  "items": [
    {
      "metadata": {
        "name": "kubernetes",
        "namespace": "default",
        "selfLink": "/api/v1/namespaces/default/endpoints/kubernetes",
        "uid": "0972c7d9-c267-4b93-a090-a417eeb9b385",
        "resourceVersion": "150",
        "creationTimestamp": "2020-03-16T20:44:25Z",
        "labels": {
          "foo": "bar"
        },
        "annotations": {
            "x": "y"
        }
      },
      "subsets": [
        {
          "addresses": [
            {
	      "hostname": "aaa.bbb",
	      "nodeName": "test-node",
              "ip": "172.17.0.2",
              "targetRef": {
                "kind": "Pod",
                "namespace": "kube-system",
                "name": "coredns-6955765f44-lnp6t",
                "uid": "cbddb2b6-5b85-40f1-8819-9a59385169bb",
                "resourceVersion": "124878"
              }
            }
          ],
          "ports": [
            {
              "name": "https",
              "port": 8443,
              "protocol": "TCP"
            }
          ]
        }
      ]
    }
  ]
}
"#;
    let (objects_by_key, meta) = parse_list::<Endpoints>(data.as_bytes()).unwrap();
    assert_eq!(meta.resource_version, "128055", "unexpected resource version");
    are_equal_labelss(
        sorted_labelss(&objects_by_key),
        vec![labels(&[
            ("__address__", "172.17.0.2:8443"),
            ("__meta_kubernetes_endpoint_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpoint_address_target_name", "coredns-6955765f44-lnp6t"),
            ("__meta_kubernetes_endpoint_hostname", "aaa.bbb"),
            ("__meta_kubernetes_endpoint_node_name", "test-node"),
            ("__meta_kubernetes_endpoint_port_name", "https"),
            ("__meta_kubernetes_endpoint_port_protocol", "TCP"),
            ("__meta_kubernetes_endpoint_ready", "true"),
            ("__meta_kubernetes_endpoints_name", "kubernetes"),
            ("__meta_kubernetes_endpoints_annotation_x", "y"),
            ("__meta_kubernetes_endpoints_annotationpresent_x", "true"),
            ("__meta_kubernetes_endpoints_label_foo", "bar"),
            ("__meta_kubernetes_endpoints_labelpresent_foo", "true"),
            ("__meta_kubernetes_namespace", "default"),
        ])],
    );
}

#[test]
fn get_endpoints_labels() {
    type Ports = BTreeMap<String, Vec<ContainerPort>>;
    let f = |container_ports: Ports,
             init_container_ports: Ports,
             endpoint_ports: Vec<EndpointPort>,
             want: Vec<Labels<'static>>| {
        let eps = Endpoints {
            metadata: ObjectMeta { name: "test-eps".into(), namespace: "default".into(), ..Default::default() },
            subsets: vec![EndpointSubset {
                ports: endpoint_ports,
                addresses: vec![EndpointAddress {
                    ip: "10.13.15.15".into(),
                    target_ref: ObjectReference {
                        kind: "Pod".into(),
                        namespace: "default".into(),
                        name: "test-pod".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let svc = Service {
            metadata: ObjectMeta { name: "test-eps".into(), namespace: "default".into(), ..Default::default() },
            spec: ServiceSpec {
                cluster_ip: "1.2.3.4".into(),
                r#type: "service-type".into(),
                ports: vec![ServicePort { name: "test-port".into(), port: 8081, ..Default::default() }],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pod = Pod {
            metadata: ObjectMeta {
                uid: "pod-uid".into(),
                name: "test-pod".into(),
                namespace: "default".into(),
                ..Default::default()
            },
            spec: PodSpec { node_name: "test-node".into(), ..Default::default() },
            status: PodStatus {
                phase: "abc".into(),
                pod_ip: "192.168.15.1".into(),
                host_ip: "4.5.6.7".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let node = Node {
            metadata: ObjectMeta { labels: map(&[("node-label", "xyz")]), ..Default::default() },
            ..Default::default()
        };
        let namespace = Namespace {
            metadata: ObjectMeta {
                name: "default".into(),
                labels: map(&[("environment", "test"), ("team", "platform")]),
                annotations: map(&[("owner", "test-team")]),
                ..Default::default()
            },
            status: NamespaceStatus { phase: "Active".into(), ..Default::default() },
            ..Default::default()
        };
        for (cn, ports) in init_container_ports {
            pod.spec.init_containers.push(Container {
                name: cn,
                image: "test-init-image".into(),
                ports,
                restart_policy: "Always".into(),
            });
        }
        for (cn, ports) in container_ports {
            pod.spec.containers.push(Container { name: cn, image: "test-image".into(), ports, ..Default::default() });
        }
        let mut gw = gw_of(vec![
            ("pod", vec![("default/test-pod", Object::Pod(Arc::new(pod)))]),
            ("service", vec![("default/test-eps", Object::Service(Arc::new(svc)))]),
            ("node", vec![("/test-node", Object::Node(Arc::new(node)))]),
            ("namespace", vec![("/default", Object::Namespace(Arc::new(namespace)))]),
        ]);
        gw.attach_node_metadata = true;
        gw.attach_namespace_metadata = true;
        let got = eps
            .get_target_labels(&gw)
            .into_iter()
            .map(|mut l| {
                l.sort();
                l
            })
            .collect();
        are_equal_labelss(got, want);
    };
    f(
        Default::default(),
        Default::default(),
        vec![EndpointPort { name: "web".into(), port: 8081, protocol: "foobar".into(), ..Default::default() }],
        vec![labels(&[
            ("__address__", "10.13.15.15:8081"),
            ("__meta_kubernetes_endpoint_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpoint_address_target_name", "test-pod"),
            ("__meta_kubernetes_endpoint_port_name", "web"),
            ("__meta_kubernetes_endpoint_port_protocol", "foobar"),
            ("__meta_kubernetes_endpoint_ready", "true"),
            ("__meta_kubernetes_endpoints_name", "test-eps"),
            ("__meta_kubernetes_namespace", "default"),
            ("__meta_kubernetes_namespace_annotation_owner", "test-team"),
            ("__meta_kubernetes_namespace_annotationpresent_owner", "true"),
            ("__meta_kubernetes_namespace_label_environment", "test"),
            ("__meta_kubernetes_namespace_label_team", "platform"),
            ("__meta_kubernetes_namespace_labelpresent_environment", "true"),
            ("__meta_kubernetes_namespace_labelpresent_team", "true"),
            ("__meta_kubernetes_node_label_node_label", "xyz"),
            ("__meta_kubernetes_node_labelpresent_node_label", "true"),
            ("__meta_kubernetes_node_name", "test-node"),
            ("__meta_kubernetes_pod_host_ip", "4.5.6.7"),
            ("__meta_kubernetes_pod_ip", "192.168.15.1"),
            ("__meta_kubernetes_pod_name", "test-pod"),
            ("__meta_kubernetes_pod_node_name", "test-node"),
            ("__meta_kubernetes_pod_phase", "abc"),
            ("__meta_kubernetes_pod_ready", "unknown"),
            ("__meta_kubernetes_pod_uid", "pod-uid"),
            ("__meta_kubernetes_service_cluster_ip", "1.2.3.4"),
            ("__meta_kubernetes_service_name", "test-eps"),
            ("__meta_kubernetes_service_type", "service-type"),
        ])],
    );
    f(
        BTreeMap::from([(
            "metrics".into(),
            vec![ContainerPort {
                name: "http-metrics".into(),
                container_port: 8428,
                protocol: "foobar".into(),
                ..Default::default()
            }],
        )]),
        Default::default(),
        vec![EndpointPort { name: "web".into(), port: 8081, protocol: "https".into(), ..Default::default() }],
        vec![
            labels(&[
                ("__address__", "10.13.15.15:8081"),
                ("__meta_kubernetes_endpoint_address_target_kind", "Pod"),
                ("__meta_kubernetes_endpoint_address_target_name", "test-pod"),
                ("__meta_kubernetes_endpoint_port_name", "web"),
                ("__meta_kubernetes_endpoint_port_protocol", "https"),
                ("__meta_kubernetes_endpoint_ready", "true"),
                ("__meta_kubernetes_endpoints_name", "test-eps"),
                ("__meta_kubernetes_namespace", "default"),
                ("__meta_kubernetes_namespace_annotation_owner", "test-team"),
                ("__meta_kubernetes_namespace_annotationpresent_owner", "true"),
                ("__meta_kubernetes_namespace_label_environment", "test"),
                ("__meta_kubernetes_namespace_label_team", "platform"),
                ("__meta_kubernetes_namespace_labelpresent_environment", "true"),
                ("__meta_kubernetes_namespace_labelpresent_team", "true"),
                ("__meta_kubernetes_node_label_node_label", "xyz"),
                ("__meta_kubernetes_node_labelpresent_node_label", "true"),
                ("__meta_kubernetes_node_name", "test-node"),
                ("__meta_kubernetes_pod_host_ip", "4.5.6.7"),
                ("__meta_kubernetes_pod_ip", "192.168.15.1"),
                ("__meta_kubernetes_pod_name", "test-pod"),
                ("__meta_kubernetes_pod_node_name", "test-node"),
                ("__meta_kubernetes_pod_phase", "abc"),
                ("__meta_kubernetes_pod_ready", "unknown"),
                ("__meta_kubernetes_pod_uid", "pod-uid"),
                ("__meta_kubernetes_service_cluster_ip", "1.2.3.4"),
                ("__meta_kubernetes_service_name", "test-eps"),
                ("__meta_kubernetes_service_type", "service-type"),
            ]),
            labels(&[
                ("__address__", "192.168.15.1:8428"),
                ("__meta_kubernetes_endpoint_address_target_kind", "Pod"),
                ("__meta_kubernetes_endpoint_address_target_name", "test-pod"),
                ("__meta_kubernetes_endpoints_name", "test-eps"),
                ("__meta_kubernetes_namespace", "default"),
                ("__meta_kubernetes_namespace_annotation_owner", "test-team"),
                ("__meta_kubernetes_namespace_annotationpresent_owner", "true"),
                ("__meta_kubernetes_namespace_label_environment", "test"),
                ("__meta_kubernetes_namespace_label_team", "platform"),
                ("__meta_kubernetes_namespace_labelpresent_environment", "true"),
                ("__meta_kubernetes_namespace_labelpresent_team", "true"),
                ("__meta_kubernetes_node_label_node_label", "xyz"),
                ("__meta_kubernetes_node_labelpresent_node_label", "true"),
                ("__meta_kubernetes_node_name", "test-node"),
                ("__meta_kubernetes_pod_container_image", "test-image"),
                ("__meta_kubernetes_pod_container_init", "false"),
                ("__meta_kubernetes_pod_container_name", "metrics"),
                ("__meta_kubernetes_pod_container_port_name", "http-metrics"),
                ("__meta_kubernetes_pod_container_port_number", "8428"),
                ("__meta_kubernetes_pod_container_port_protocol", "foobar"),
                ("__meta_kubernetes_pod_host_ip", "4.5.6.7"),
                ("__meta_kubernetes_pod_ip", "192.168.15.1"),
                ("__meta_kubernetes_pod_name", "test-pod"),
                ("__meta_kubernetes_pod_node_name", "test-node"),
                ("__meta_kubernetes_pod_phase", "abc"),
                ("__meta_kubernetes_pod_ready", "unknown"),
                ("__meta_kubernetes_pod_uid", "pod-uid"),
                ("__meta_kubernetes_service_cluster_ip", "1.2.3.4"),
                ("__meta_kubernetes_service_name", "test-eps"),
                ("__meta_kubernetes_service_type", "service-type"),
            ]),
        ],
    );
    f(
        BTreeMap::from([(
            "metrics".into(),
            vec![ContainerPort {
                name: "web".into(),
                container_port: 8428,
                protocol: "sdc".into(),
                ..Default::default()
            }],
        )]),
        Default::default(),
        vec![EndpointPort { name: "web".into(), port: 8428, protocol: "xabc".into(), ..Default::default() }],
        vec![labels(&[
            ("__address__", "10.13.15.15:8428"),
            ("__meta_kubernetes_endpoint_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpoint_address_target_name", "test-pod"),
            ("__meta_kubernetes_endpoint_port_name", "web"),
            ("__meta_kubernetes_endpoint_port_protocol", "xabc"),
            ("__meta_kubernetes_endpoint_ready", "true"),
            ("__meta_kubernetes_endpoints_name", "test-eps"),
            ("__meta_kubernetes_namespace", "default"),
            ("__meta_kubernetes_namespace_annotation_owner", "test-team"),
            ("__meta_kubernetes_namespace_annotationpresent_owner", "true"),
            ("__meta_kubernetes_namespace_label_environment", "test"),
            ("__meta_kubernetes_namespace_label_team", "platform"),
            ("__meta_kubernetes_namespace_labelpresent_environment", "true"),
            ("__meta_kubernetes_namespace_labelpresent_team", "true"),
            ("__meta_kubernetes_node_label_node_label", "xyz"),
            ("__meta_kubernetes_node_labelpresent_node_label", "true"),
            ("__meta_kubernetes_node_name", "test-node"),
            ("__meta_kubernetes_pod_container_image", "test-image"),
            ("__meta_kubernetes_pod_container_init", "false"),
            ("__meta_kubernetes_pod_container_name", "metrics"),
            ("__meta_kubernetes_pod_container_port_name", "web"),
            ("__meta_kubernetes_pod_container_port_number", "8428"),
            ("__meta_kubernetes_pod_container_port_protocol", "sdc"),
            ("__meta_kubernetes_pod_host_ip", "4.5.6.7"),
            ("__meta_kubernetes_pod_ip", "192.168.15.1"),
            ("__meta_kubernetes_pod_name", "test-pod"),
            ("__meta_kubernetes_pod_node_name", "test-node"),
            ("__meta_kubernetes_pod_phase", "abc"),
            ("__meta_kubernetes_pod_ready", "unknown"),
            ("__meta_kubernetes_pod_uid", "pod-uid"),
            ("__meta_kubernetes_service_cluster_ip", "1.2.3.4"),
            ("__meta_kubernetes_service_name", "test-eps"),
            ("__meta_kubernetes_service_type", "service-type"),
        ])],
    );
    f(
        Default::default(),
        BTreeMap::from([(
            "metrics".into(),
            vec![ContainerPort {
                name: "web".into(),
                container_port: 8428,
                protocol: "sdc".into(),
                ..Default::default()
            }],
        )]),
        vec![EndpointPort { name: "web".into(), port: 8428, protocol: "xabc".into(), ..Default::default() }],
        vec![labels(&[
            ("__address__", "10.13.15.15:8428"),
            ("__meta_kubernetes_endpoint_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpoint_address_target_name", "test-pod"),
            ("__meta_kubernetes_endpoint_port_name", "web"),
            ("__meta_kubernetes_endpoint_port_protocol", "xabc"),
            ("__meta_kubernetes_endpoint_ready", "true"),
            ("__meta_kubernetes_endpoints_name", "test-eps"),
            ("__meta_kubernetes_namespace", "default"),
            ("__meta_kubernetes_namespace_annotation_owner", "test-team"),
            ("__meta_kubernetes_namespace_annotationpresent_owner", "true"),
            ("__meta_kubernetes_namespace_label_environment", "test"),
            ("__meta_kubernetes_namespace_label_team", "platform"),
            ("__meta_kubernetes_namespace_labelpresent_environment", "true"),
            ("__meta_kubernetes_namespace_labelpresent_team", "true"),
            ("__meta_kubernetes_node_label_node_label", "xyz"),
            ("__meta_kubernetes_node_labelpresent_node_label", "true"),
            ("__meta_kubernetes_node_name", "test-node"),
            ("__meta_kubernetes_pod_container_image", "test-init-image"),
            ("__meta_kubernetes_pod_container_init", "true"),
            ("__meta_kubernetes_pod_container_name", "metrics"),
            ("__meta_kubernetes_pod_container_port_name", "web"),
            ("__meta_kubernetes_pod_container_port_number", "8428"),
            ("__meta_kubernetes_pod_container_port_protocol", "sdc"),
            ("__meta_kubernetes_pod_host_ip", "4.5.6.7"),
            ("__meta_kubernetes_pod_ip", "192.168.15.1"),
            ("__meta_kubernetes_pod_name", "test-pod"),
            ("__meta_kubernetes_pod_node_name", "test-node"),
            ("__meta_kubernetes_pod_phase", "abc"),
            ("__meta_kubernetes_pod_ready", "unknown"),
            ("__meta_kubernetes_pod_uid", "pod-uid"),
            ("__meta_kubernetes_service_cluster_ip", "1.2.3.4"),
            ("__meta_kubernetes_service_name", "test-eps"),
            ("__meta_kubernetes_service_type", "service-type"),
        ])],
    );
}

#[test]
fn get_endpoints_labels_pod_in_other_namespace() {
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11798
    let eps = Endpoints {
        metadata: ObjectMeta { name: "demo".into(), namespace: "ns-a".into(), ..Default::default() },
        subsets: vec![EndpointSubset {
            addresses: vec![EndpointAddress {
                ip: "10.1.2.3".into(),
                target_ref: ObjectReference {
                    kind: "Pod".into(),
                    namespace: "ns-b".into(),
                    name: "demo-backend".into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ports: vec![EndpointPort { name: "http".into(), port: 8080, ..Default::default() }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut gw = gw_with_pod_in_other_namespace();
    for with_service in [true, false] {
        if !with_service {
            for u in gw.m.values_mut().filter(|u| u.role == "service") {
                u.objects_by_key.remove("ns-a/demo");
            }
        }
        let ms = eps.get_target_labels(&gw);
        assert_eq!(ms.len(), 2, "unexpected number of targets");
        ms.into_iter().for_each(check_namespace_labels);
    }
}

#[test]
fn parse_errors_do_not_quote_the_response() {
    for body in [r#"{"items":"S3CRET_BODY"}"#, r#""S3CRET_BODY""#, r#"{"S3CRET_BODY"#] {
        let err = format!("{:#}", parse_list::<Endpoints>(body.as_bytes()).err().unwrap());
        assert!(!err.contains("S3CRET_BODY"), "{err}");
    }
}
