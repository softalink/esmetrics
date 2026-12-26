#![allow(clippy::needless_update)] // Struct literals converted from Go.
use crate::discovery::kubernetes::testutil::{are_equal_labelss, sorted_labelss};
use crate::discovery::kubernetes::types::parse_list;
use crate::discovery::testutil::labels;
use std::collections::BTreeMap;

use super::*;
use crate::discovery::kubernetes::endpoints::{EndpointPort, ObjectReference};
use crate::discovery::kubernetes::endpointslice::{Endpoint, EndpointConditions};
use crate::discovery::kubernetes::namespace::{Namespace, NamespaceStatus};
use crate::discovery::kubernetes::node::Node;
use crate::discovery::kubernetes::pod::{Container, ContainerPort, Pod, PodSpec, PodStatus};
use crate::discovery::kubernetes::service::Service;
use crate::discovery::kubernetes::service::{ServicePort, ServiceSpec};
use crate::discovery::kubernetes::testutil::{check_namespace_labels, gw_of, gw_with_pod_in_other_namespace, map};
use crate::discovery::kubernetes::types::{Object, ObjectMeta};
use std::sync::Arc;

#[test]
fn parse_endpoint_slice_list_fail() {
    let f = |s: &str| {
        assert!(parse_list::<EndpointSlice>(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    };
    f("");
    f(r#"{"items": [1,2,3]"#);
    f(r#"{"items": [
    {
      "metadata": {
        "name": "kubernetes"}]}"#);
}

#[test]
fn parse_endpoint_slice_list_success() {
    let data = r#"{
  "kind": "EndpointSliceList",
  "apiVersion": "discovery.k8s.io/v1",
  "metadata": {
    "selfLink": "/apis/discovery.k8s.io/v1/endpointslices",
    "resourceVersion": "1177"
  },
  "items": [
    {
      "metadata": {
        "name": "kubernetes",
        "namespace": "default",
        "selfLink": "/apis/discovery.k8s.io/v1/namespaces/default/endpointslices/kubernetes",
        "uid": "a60d9173-5fe4-4bc3-87a6-269daee71f8a",
        "resourceVersion": "159",
        "generation": 1,
        "creationTimestamp": "2020-09-07T14:27:22Z",
        "labels": {
          "kubernetes.io/service-name": "kubernetes"
        },
        "managedFields": [
          {
            "manager": "kube-apiserver",
            "operation": "Update",
            "apiVersion": "discovery.k8s.io/v1",
            "time": "2020-09-07T14:27:22Z",
            "fieldsType": "FieldsV1",
            "fieldsV1": {"f:addressType":{},"f:endpoints":{},"f:metadata":{"f:labels":{".":{},"f:kubernetes.io/service-name":{}}},"f:ports":{}}
          }
        ]
      },
      "addressType": "IPv4",
      "endpoints": [
        {
          "addresses": [
            "172.18.0.2"
          ],
          "conditions": {
            "ready": false,
            "serving": false,
            "terminating": true
          }
        }
      ],
      "ports": [
        {
          "name": "https",
          "protocol": "TCP",
          "port": 6443
        }
      ]
    },
    {
      "metadata": {
        "name": "kube-dns-22mvb",
        "generateName": "kube-dns-",
        "namespace": "kube-system",
        "selfLink": "/apis/discovery.k8s.io/v1/namespaces/kube-system/endpointslices/kube-dns-22mvb",
        "uid": "7c95c854-f34c-48e1-86f5-bb8269113c11",
        "resourceVersion": "604",
        "generation": 5,
        "creationTimestamp": "2020-09-07T14:27:39Z",
        "labels": {
          "endpointslice.kubernetes.io/managed-by": "endpointslice-controller.k8s.io",
          "kubernetes.io/service-name": "kube-dns"
        },
        "annotations": {
          "endpoints.kubernetes.io/last-change-trigger-time": "2020-09-07T14:28:35Z"
        },
        "ownerReferences": [
          {
            "apiVersion": "v1",
            "kind": "Service",
            "name": "kube-dns",
            "uid": "509e80d8-6d05-487b-bfff-74f5768f1024",
            "controller": true,
            "blockOwnerDeletion": true
          }
        ],
        "managedFields": [
          {
            "manager": "kube-controller-manager",
            "operation": "Update",
            "apiVersion": "discovery.k8s.io/v1",
            "time": "2020-09-07T14:28:35Z",
            "fieldsType": "FieldsV1",
            "fieldsV1": {"f:addressType":{},"f:endpoints":{},"f:metadata":{"f:annotations":{".":{},"f:endpoints.kubernetes.io/last-change-trigger-time":{}},"f:generateName":{},"f:labels":{".":{},"f:endpointslice.kubernetes.io/managed-by":{},"f:kubernetes.io/service-name":{}},"f:ownerReferences":{".":{},"k:{\"uid\":\"509e80d8-6d05-487b-bfff-74f5768f1024\"}":{".":{},"f:apiVersion":{},"f:blockOwnerDeletion":{},"f:controller":{},"f:kind":{},"f:name":{},"f:uid":{}}}},"f:ports":{}}
          }
        ]
      },
      "addressType": "IPv4",
      "endpoints": [
        {
          "addresses": [
            "10.244.0.3"
          ],
          "conditions": {
            "ready": true,
            "serving": true,
            "terminating": false
          },
          "targetRef": {
            "kind": "Pod",
            "namespace": "kube-system",
            "name": "coredns-66bff467f8-z8czk",
            "uid": "36a545ff-dbba-4192-a5f6-1dbb0c21c73d",
            "resourceVersion": "603"
          },
          "topology": {
            "kubernetes.io/hostname": "kind-control-plane"
          }
        }
      ],
      "ports": [
        {
          "name": "metrics",
          "protocol": "TCP",
          "port": 9153
        },
        {
          "name": "dns",
          "protocol": "UDP",
          "port": 53
        }
      ]
    }
  ]
}"#;
    let (objects_by_key, meta) = parse_list::<EndpointSlice>(data.as_bytes()).unwrap();
    assert_eq!(meta.resource_version, "1177", "unexpected resource version");
    are_equal_labelss(
        sorted_labelss(&objects_by_key),
        vec![
            labels(&[
                ("__address__", "10.244.0.3:53"),
                ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
                ("__meta_kubernetes_endpointslice_address_target_name", "coredns-66bff467f8-z8czk"),
                ("__meta_kubernetes_endpointslice_address_type", "IPv4"),
                (
                    "__meta_kubernetes_endpointslice_annotation_endpoints_kubernetes_io_last_change_trigger_time",
                    "2020-09-07T14:28:35Z",
                ),
                (
                    "__meta_kubernetes_endpointslice_annotationpresent_endpoints_kubernetes_io_last_change_trigger_time",
                    "true",
                ),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "false"),
                ("__meta_kubernetes_endpointslice_endpoint_topology_kubernetes_io_hostname", "kind-control-plane"),
                ("__meta_kubernetes_endpointslice_endpoint_topology_present_kubernetes_io_hostname", "true"),
                (
                    "__meta_kubernetes_endpointslice_label_endpointslice_kubernetes_io_managed_by",
                    "endpointslice-controller.k8s.io",
                ),
                ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "kube-dns"),
                ("__meta_kubernetes_endpointslice_labelpresent_endpointslice_kubernetes_io_managed_by", "true"),
                ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
                ("__meta_kubernetes_endpointslice_name", "kube-dns-22mvb"),
                ("__meta_kubernetes_endpointslice_port", "53"),
                ("__meta_kubernetes_endpointslice_port_name", "dns"),
                ("__meta_kubernetes_endpointslice_port_protocol", "UDP"),
                ("__meta_kubernetes_namespace", "kube-system"),
            ]),
            labels(&[
                ("__address__", "10.244.0.3:9153"),
                ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
                ("__meta_kubernetes_endpointslice_address_target_name", "coredns-66bff467f8-z8czk"),
                ("__meta_kubernetes_endpointslice_address_type", "IPv4"),
                (
                    "__meta_kubernetes_endpointslice_annotation_endpoints_kubernetes_io_last_change_trigger_time",
                    "2020-09-07T14:28:35Z",
                ),
                (
                    "__meta_kubernetes_endpointslice_annotationpresent_endpoints_kubernetes_io_last_change_trigger_time",
                    "true",
                ),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "false"),
                ("__meta_kubernetes_endpointslice_endpoint_topology_kubernetes_io_hostname", "kind-control-plane"),
                ("__meta_kubernetes_endpointslice_endpoint_topology_present_kubernetes_io_hostname", "true"),
                (
                    "__meta_kubernetes_endpointslice_label_endpointslice_kubernetes_io_managed_by",
                    "endpointslice-controller.k8s.io",
                ),
                ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "kube-dns"),
                ("__meta_kubernetes_endpointslice_labelpresent_endpointslice_kubernetes_io_managed_by", "true"),
                ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
                ("__meta_kubernetes_endpointslice_name", "kube-dns-22mvb"),
                ("__meta_kubernetes_endpointslice_port", "9153"),
                ("__meta_kubernetes_endpointslice_port_name", "metrics"),
                ("__meta_kubernetes_endpointslice_port_protocol", "TCP"),
                ("__meta_kubernetes_namespace", "kube-system"),
            ]),
            labels(&[
                ("__address__", "172.18.0.2:6443"),
                ("__meta_kubernetes_endpointslice_address_type", "IPv4"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "false"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "false"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "true"),
                ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "kubernetes"),
                ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
                ("__meta_kubernetes_endpointslice_name", "kubernetes"),
                ("__meta_kubernetes_endpointslice_port", "6443"),
                ("__meta_kubernetes_endpointslice_port_name", "https"),
                ("__meta_kubernetes_endpointslice_port_protocol", "TCP"),
                ("__meta_kubernetes_namespace", "default"),
            ]),
        ],
    );
}

#[test]
fn get_endpointslice_labels() {
    type Ports = BTreeMap<String, Vec<ContainerPort>>;
    let f = |container_ports: Ports,
             init_container_ports: Ports,
             endpoint_ports: Vec<EndpointPort>,
             want: Vec<Labels<'static>>| {
        let eps = EndpointSlice {
            metadata: ObjectMeta {
                name: "test-eps".into(),
                namespace: "default".into(),
                labels: map(&[("kubernetes.io/service-name", "test-svc")]),
                ..Default::default()
            },
            endpoints: vec![Endpoint {
                addresses: vec!["10.13.15.15".into()],
                conditions: EndpointConditions { ready: true, serving: true, terminating: false, ..Default::default() },
                hostname: "foo.bar".into(),
                node_name: "test-node".into(),
                target_ref: ObjectReference {
                    kind: "Pod".into(),
                    namespace: "default".into(),
                    name: "test-pod".into(),
                    ..Default::default()
                },
                topology: BTreeMap::from([("x".into(), "y".into())]),
                ..Default::default()
            }],
            address_type: "foobar".into(),
            ports: endpoint_ports,
            ..Default::default()
        };
        let svc = Service {
            metadata: ObjectMeta { name: "test-svc".into(), namespace: "default".into(), ..Default::default() },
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
            ("service", vec![("default/test-svc", Object::Service(Arc::new(svc)))]),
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
            ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpointslice_address_target_name", "test-pod"),
            ("__meta_kubernetes_endpointslice_address_type", "foobar"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "false"),
            ("__meta_kubernetes_endpointslice_endpoint_hostname", "foo.bar"),
            ("__meta_kubernetes_endpointslice_endpoint_node_name", "test-node"),
            ("__meta_kubernetes_endpointslice_endpoint_topology_present_x", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_topology_x", "y"),
            ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "test-svc"),
            ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
            ("__meta_kubernetes_endpointslice_name", "test-eps"),
            ("__meta_kubernetes_endpointslice_port", "8081"),
            ("__meta_kubernetes_endpointslice_port_name", "web"),
            ("__meta_kubernetes_endpointslice_port_protocol", "foobar"),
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
            ("__meta_kubernetes_service_name", "test-svc"),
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
                ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
                ("__meta_kubernetes_endpointslice_address_target_name", "test-pod"),
                ("__meta_kubernetes_endpointslice_address_type", "foobar"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "false"),
                ("__meta_kubernetes_endpointslice_endpoint_hostname", "foo.bar"),
                ("__meta_kubernetes_endpointslice_endpoint_node_name", "test-node"),
                ("__meta_kubernetes_endpointslice_endpoint_topology_present_x", "true"),
                ("__meta_kubernetes_endpointslice_endpoint_topology_x", "y"),
                ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "test-svc"),
                ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
                ("__meta_kubernetes_endpointslice_name", "test-eps"),
                ("__meta_kubernetes_endpointslice_port", "8081"),
                ("__meta_kubernetes_endpointslice_port_name", "web"),
                ("__meta_kubernetes_endpointslice_port_protocol", "https"),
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
                ("__meta_kubernetes_service_name", "test-svc"),
                ("__meta_kubernetes_service_type", "service-type"),
            ]),
            labels(&[
                ("__address__", "192.168.15.1:8428"),
                ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
                ("__meta_kubernetes_endpointslice_address_target_name", "test-pod"),
                ("__meta_kubernetes_endpointslice_address_type", "foobar"),
                ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "test-svc"),
                ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
                ("__meta_kubernetes_endpointslice_name", "test-eps"),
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
                ("__meta_kubernetes_service_name", "test-svc"),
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
            ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpointslice_address_target_name", "test-pod"),
            ("__meta_kubernetes_endpointslice_address_type", "foobar"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "false"),
            ("__meta_kubernetes_endpointslice_endpoint_hostname", "foo.bar"),
            ("__meta_kubernetes_endpointslice_endpoint_node_name", "test-node"),
            ("__meta_kubernetes_endpointslice_endpoint_topology_present_x", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_topology_x", "y"),
            ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "test-svc"),
            ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
            ("__meta_kubernetes_endpointslice_name", "test-eps"),
            ("__meta_kubernetes_endpointslice_port", "8428"),
            ("__meta_kubernetes_endpointslice_port_name", "web"),
            ("__meta_kubernetes_endpointslice_port_protocol", "xabc"),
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
            ("__meta_kubernetes_service_name", "test-svc"),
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
            ("__meta_kubernetes_endpointslice_address_target_kind", "Pod"),
            ("__meta_kubernetes_endpointslice_address_target_name", "test-pod"),
            ("__meta_kubernetes_endpointslice_address_type", "foobar"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_ready", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_serving", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_conditions_terminating", "false"),
            ("__meta_kubernetes_endpointslice_endpoint_hostname", "foo.bar"),
            ("__meta_kubernetes_endpointslice_endpoint_node_name", "test-node"),
            ("__meta_kubernetes_endpointslice_endpoint_topology_present_x", "true"),
            ("__meta_kubernetes_endpointslice_endpoint_topology_x", "y"),
            ("__meta_kubernetes_endpointslice_label_kubernetes_io_service_name", "test-svc"),
            ("__meta_kubernetes_endpointslice_labelpresent_kubernetes_io_service_name", "true"),
            ("__meta_kubernetes_endpointslice_name", "test-eps"),
            ("__meta_kubernetes_endpointslice_port", "8428"),
            ("__meta_kubernetes_endpointslice_port_name", "web"),
            ("__meta_kubernetes_endpointslice_port_protocol", "xabc"),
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
            ("__meta_kubernetes_service_name", "test-svc"),
            ("__meta_kubernetes_service_type", "service-type"),
        ])],
    );
}

#[test]
fn get_endpoint_slice_labels_pod_in_other_namespace() {
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11798
    let eps = EndpointSlice {
        metadata: ObjectMeta {
            name: "demo-1".into(),
            namespace: "ns-a".into(),
            labels: map(&[("kubernetes.io/service-name", "demo")]),
            ..Default::default()
        },
        endpoints: vec![Endpoint {
            addresses: vec!["10.1.2.3".into()],
            target_ref: ObjectReference {
                kind: "Pod".into(),
                namespace: "ns-b".into(),
                name: "demo-backend".into(),
                ..Default::default()
            },
            ..Default::default()
        }],
        address_type: "IPv4".into(),
        ports: vec![EndpointPort { name: "http".into(), port: 8080, ..Default::default() }],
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
