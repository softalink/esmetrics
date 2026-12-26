#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::BTreeMap;

use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;
#[test]
fn parse_services_response() {
    let data = r#"[
  {
    "ID": "tgsci5gd31aai3jyudv98pqxf",
    "Version": {
      "Index": 25
    },
    "CreatedAt": "2020-10-06T11:17:31.948808444Z",
    "UpdatedAt": "2020-10-06T11:17:31.950195138Z",
    "Spec": {
      "Name": "redis2",
      "Labels": {},
      "TaskTemplate": {
        "ContainerSpec": {
          "Image": "redis:3.0.6@sha256:6a692a76c2081888b589e26e6ec835743119fe453d67ecf03df7de5b73d69842",
          "Init": false,
          "DNSConfig": {},
          "Isolation": "default"
        },
        "Resources": {
          "Limits": {},
          "Reservations": {}
        }
      },
      "Mode": {
        "Replicated": {}
      },
      "EndpointSpec": {
        "Mode": "vip",
        "Ports": [
          {
            "Protocol": "tcp",
            "TargetPort": 6379,
            "PublishedPort": 8081,
            "PublishMode": "ingress"
          }
        ]
      }
    },
    "Endpoint": {
      "Spec": {
        "Mode": "vip",
        "Ports": [
          {
            "Protocol": "tcp",
            "TargetPort": 6379,
            "PublishedPort": 8081,
            "PublishMode": "ingress"
          }
        ]
      },
      "Ports": [
        {
          "Protocol": "tcp",
          "TargetPort": 6379,
          "PublishedPort": 8081,
          "PublishMode": "ingress"
        }
      ],
      "VirtualIPs": [
        {
          "NetworkID": "qs0hog6ldlei9ct11pr3c77v1",
          "Addr": "10.0.0.3/24"
        }
      ]
    }
  }
]"#;
    let want = vec![Service {
        id: "tgsci5gd31aai3jyudv98pqxf".into(),
        spec: ServiceSpec {
            labels: Default::default(),
            name: "redis2".into(),
            task_template: TaskTemplate {
                container_spec: ContainerSpec {
                    image: "redis:3.0.6@sha256:6a692a76c2081888b589e26e6ec835743119fe453d67ecf03df7de5b73d69842".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            mode: ServiceSpecMode {
                replicated: Some(serde_json::Value::Object(Default::default())),
                ..Default::default()
            },
            ..Default::default()
        },
        endpoint: ServiceEndpoint {
            ports: vec![PortConfig {
                protocol: "tcp".into(),
                publish_mode: "ingress".into(),
                published_port: 8081,
                ..Default::default()
            }],
            virtual_ips: vec![VirtualIp {
                network_id: "qs0hog6ldlei9ct11pr3c77v1".into(),
                addr: "10.0.0.3/24".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    }];
    assert_eq!(super::parse_services_response(data.as_bytes()).unwrap(), want);
}

type NetworkLabels = BTreeMap<String, Labels<'static>>;

#[test]
fn add_services_labels() {
    let f = |services: Vec<Service>, networks: NetworkLabels, want: Vec<Labels<'static>>| {
        let got = super::add_services_labels(&services, &networks.into_iter().collect(), 9100);
        test_equal_labelss(&got, &want);
    };
    let services = vec![Service {
        id: "tgsci5gd31aai3jyudv98pqxf".into(),
        spec: ServiceSpec {
            labels: Default::default(),
            name: "redis2".into(),
            task_template: TaskTemplate {
                container_spec: ContainerSpec {
                    hostname: "node1".into(),
                    image: "redis:3.0.6@sha256:6a692a76c2081888b589e26e6ec835743119fe453d67ecf03df7de5b73d69842".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            mode: ServiceSpecMode {
                replicated: Some(serde_json::Value::Object(Default::default())),
                ..Default::default()
            },
            ..Default::default()
        },
        endpoint: ServiceEndpoint {
            ports: vec![PortConfig {
                protocol: "tcp".into(),
                name: "redis".into(),
                publish_mode: "ingress".into(),
                ..Default::default()
            }],
            virtual_ips: vec![VirtualIp {
                network_id: "qs0hog6ldlei9ct11pr3c77v1".into(),
                addr: "10.0.0.3/24".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    }];
    let networks_labels = BTreeMap::from([(
        "qs0hog6ldlei9ct11pr3c77v1".into(),
        labels(&[
            ("__meta_dockerswarm_network_id", "qs0hog6ldlei9ct11pr3c77v1"),
            ("__meta_dockerswarm_network_ingress", "true"),
            ("__meta_dockerswarm_network_internal", "false"),
            ("__meta_dockerswarm_network_label_key1", "value1"),
            ("__meta_dockerswarm_network_name", "ingress"),
            ("__meta_dockerswarm_network_scope", "swarm"),
        ]),
    )]);
    let labelss_expected = vec![labels(&[
        ("__address__", "10.0.0.3:0"),
        ("__meta_dockerswarm_network_id", "qs0hog6ldlei9ct11pr3c77v1"),
        ("__meta_dockerswarm_network_ingress", "true"),
        ("__meta_dockerswarm_network_internal", "false"),
        ("__meta_dockerswarm_network_label_key1", "value1"),
        ("__meta_dockerswarm_network_name", "ingress"),
        ("__meta_dockerswarm_network_scope", "swarm"),
        ("__meta_dockerswarm_service_endpoint_port_name", "redis"),
        ("__meta_dockerswarm_service_endpoint_port_publish_mode", "ingress"),
        ("__meta_dockerswarm_service_id", "tgsci5gd31aai3jyudv98pqxf"),
        ("__meta_dockerswarm_service_mode", "replicated"),
        ("__meta_dockerswarm_service_name", "redis2"),
        ("__meta_dockerswarm_service_task_container_hostname", "node1"),
        (
            "__meta_dockerswarm_service_task_container_image",
            "redis:3.0.6@sha256:6a692a76c2081888b589e26e6ec835743119fe453d67ecf03df7de5b73d69842",
        ),
        ("__meta_dockerswarm_service_updating_status", ""),
    ])];
    f(services.clone(), networks_labels.clone(), labelss_expected.clone());
}
