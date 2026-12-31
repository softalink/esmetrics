#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::BTreeMap;

use super::super::services::*;
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;
#[test]
fn parse_tasks() {
    let data = r#"[
  {
    "ID": "t4rdm7j2y9yctbrksiwvsgpu5",
    "Version": {
      "Index": 23
    },
    "Spec": {
      "ContainerSpec": {
        "Image": "redis:3.0.6@sha256:6a692a76c2081888b589e26e6ec835743119fe453d67ecf03df7de5b73d69842",
        "Init": false,
        "Labels": {
	    "label1": "value1"
        }
      },
      "Resources": {
        "Limits": {},
        "Reservations": {}
      },
      "Placement": {
        "Platforms": [
          {
            "Architecture": "amd64",
            "OS": "linux"
          }
        ]
      },
      "ForceUpdate": 0
    },
    "ServiceID": "t91nf284wzle1ya09lqvyjgnq",
    "Slot": 1,
    "NodeID": "qauwmifceyvqs0sipvzu8oslu",
    "Status": {
      "State": "running",
      "ContainerStatus": {
        "ContainerID": "33034b69f6fa5f808098208752fd1fe4e0e1ca86311988cea6a73b998cdc62e8",
        "ExitCode": 0
      },
      "PortStatus": {}
    },
    "DesiredState": "running"
  }
]
"#;
    let want = vec![Task {
        id: "t4rdm7j2y9yctbrksiwvsgpu5".into(),
        service_id: "t91nf284wzle1ya09lqvyjgnq".into(),
        node_id: "qauwmifceyvqs0sipvzu8oslu".into(),
        spec: TaskSpec {
            container_spec: TaskContainerSpec {
                labels: BTreeMap::from([("label1".into(), "value1".into())]),
                ..Default::default()
            },
            ..Default::default()
        },
        desired_state: "running".into(),
        slot: 1,
        status: TaskStatus {
            state: "running".into(),
            container_status: ContainerStatus {
                container_id: "33034b69f6fa5f808098208752fd1fe4e0e1ca86311988cea6a73b998cdc62e8".into(),
                ..Default::default()
            },
            port_status: PortStatus { ..Default::default() },
            ..Default::default()
        },
        ..Default::default()
    }];
    assert_eq!(super::parse_tasks(data.as_bytes()).unwrap(), want);
}

type NetworkLabels = BTreeMap<String, Labels<'static>>;

#[test]
fn add_tasks_labels() {
    let f = |tasks: Vec<Task>,
             nodes: Vec<Labels<'static>>,
             networks: NetworkLabels,
             service_labels: Vec<Labels<'static>>,
             services: Vec<Service>,
             want: Vec<Labels<'static>>| {
        let got =
            super::add_tasks_labels(&tasks, &nodes, &service_labels, &networks.into_iter().collect(), &services, 9100);
        test_equal_labelss(&got, &want);
    };
    let tasks = vec![Task {
        id: "t4rdm7j2y9yctbrksiwvsgpu5".into(),
        service_id: "t91nf284wzle1ya09lqvyjgnq".into(),
        node_id: "qauwmifceyvqs0sipvzu8oslu".into(),
        desired_state: "running".into(),
        slot: 1,
        status: TaskStatus {
            state: "running".into(),
            container_status: ContainerStatus {
                container_id: "33034b69f6fa5f808098208752fd1fe4e0e1ca86311988cea6a73b998cdc62e8".into(),
                ..Default::default()
            },
            port_status: PortStatus {
                ports: vec![PortConfig {
                    publish_mode: "ingress".into(),
                    name: "redis".into(),
                    protocol: "tcp".into(),
                    published_port: 6379,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    }];
    let svc_labels = vec![
        labels(&[
            ("__meta_dockerswarm_service_id", "t91nf284wzle1ya09lqvyjgnq"),
            ("__meta_dockerswarm_service_name", "real_service_name"),
            ("__meta_dockerswarm_service_mode", "real_service_mode"),
        ]),
        labels(&[
            ("__meta_dockerswarm_service_id", "fake_service_id"),
            ("__meta_dockerswarm_service_name", "fake_service_name"),
            ("__meta_dockerswarm_service_mode", "fake_service_mode"),
        ]),
    ];
    let nodes_labels = vec![labels(&[
        ("__address__", "172.31.40.97:9100"),
        ("__meta_dockerswarm_node_address", "172.31.40.97"),
        ("__meta_dockerswarm_node_availability", "active"),
        ("__meta_dockerswarm_node_engine_version", "19.03.11"),
        ("__meta_dockerswarm_node_hostname", "ip-172-31-40-97"),
        ("__meta_dockerswarm_node_id", "qauwmifceyvqs0sipvzu8oslu"),
        ("__meta_dockerswarm_node_platform_architecture", "x86_64"),
        ("__meta_dockerswarm_node_platform_os", "linux"),
        ("__meta_dockerswarm_node_role", "manager"),
        ("__meta_dockerswarm_node_status", "ready"),
    ])];
    let labelss_expected = vec![labels(&[
        ("__address__", "172.31.40.97:6379"),
        ("__meta_dockerswarm_node_address", "172.31.40.97"),
        ("__meta_dockerswarm_node_availability", "active"),
        ("__meta_dockerswarm_node_engine_version", "19.03.11"),
        ("__meta_dockerswarm_node_hostname", "ip-172-31-40-97"),
        ("__meta_dockerswarm_node_id", "qauwmifceyvqs0sipvzu8oslu"),
        ("__meta_dockerswarm_node_platform_architecture", "x86_64"),
        ("__meta_dockerswarm_node_platform_os", "linux"),
        ("__meta_dockerswarm_node_role", "manager"),
        ("__meta_dockerswarm_node_status", "ready"),
        ("__meta_dockerswarm_task_container_id", "33034b69f6fa5f808098208752fd1fe4e0e1ca86311988cea6a73b998cdc62e8"),
        ("__meta_dockerswarm_task_desired_state", "running"),
        ("__meta_dockerswarm_task_id", "t4rdm7j2y9yctbrksiwvsgpu5"),
        ("__meta_dockerswarm_task_port_publish_mode", "ingress"),
        ("__meta_dockerswarm_task_slot", "1"),
        ("__meta_dockerswarm_task_state", "running"),
        ("__meta_dockerswarm_service_id", "t91nf284wzle1ya09lqvyjgnq"),
        ("__meta_dockerswarm_service_name", "real_service_name"),
        ("__meta_dockerswarm_service_mode", "real_service_mode"),
    ])];
    f(
        tasks.clone(),
        nodes_labels.clone(),
        Default::default(),
        svc_labels.clone(),
        Default::default(),
        labelss_expected.clone(),
    );
    let tasks = vec![Task {
        id: "t4rdm7j2y9yctbrksiwvsgpu5".into(),
        service_id: "tgsci5gd31aai3jyudv98pqxf".into(),
        node_id: "qauwmifceyvqs0sipvzu8oslu".into(),
        desired_state: "running".into(),
        slot: 1,
        networks_attachments: vec![NetworkAttachment {
            network: Network { id: "qs0hog6ldlei9ct11pr3c77v1".into(), ..Default::default() },
            addresses: vec!["10.10.15.15/24".into()],
            ..Default::default()
        }],
        status: TaskStatus {
            state: "running".into(),
            container_status: ContainerStatus {
                container_id: "33034b69f6fa5f808098208752fd1fe4e0e1ca86311988cea6a73b998cdc62e8".into(),
                ..Default::default()
            },
            port_status: PortStatus { ..Default::default() },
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
    let nodes_labels = vec![labels(&[
        ("__address__", "172.31.40.97:9100"),
        ("__meta_dockerswarm_node_address", "172.31.40.97"),
        ("__meta_dockerswarm_node_availability", "active"),
        ("__meta_dockerswarm_node_engine_version", "19.03.11"),
        ("__meta_dockerswarm_node_hostname", "ip-172-31-40-97"),
        ("__meta_dockerswarm_node_id", "qauwmifceyvqs0sipvzu8oslu"),
        ("__meta_dockerswarm_node_platform_architecture", "x86_64"),
        ("__meta_dockerswarm_node_platform_os", "linux"),
        ("__meta_dockerswarm_node_role", "manager"),
        ("__meta_dockerswarm_node_status", "ready"),
    ])];
    let svc_labels = vec![
        labels(&[
            ("__meta_dockerswarm_service_id", "tgsci5gd31aai3jyudv98pqxf"),
            ("__meta_dockerswarm_service_name", "redis2"),
            ("__meta_dockerswarm_service_mode", "replicated"),
        ]),
        labels(&[
            ("__meta_dockerswarm_service_id", "fake_service_id"),
            ("__meta_dockerswarm_service_name", "fake_service_name"),
            ("__meta_dockerswarm_service_mode", "fake_service_mode"),
        ]),
    ];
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
                published_port: 6379,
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
    let labelss_expected = vec![labels(&[
        ("__address__", "10.10.15.15:6379"),
        ("__meta_dockerswarm_network_id", "qs0hog6ldlei9ct11pr3c77v1"),
        ("__meta_dockerswarm_network_ingress", "true"),
        ("__meta_dockerswarm_network_internal", "false"),
        ("__meta_dockerswarm_network_label_key1", "value1"),
        ("__meta_dockerswarm_network_name", "ingress"),
        ("__meta_dockerswarm_network_scope", "swarm"),
        ("__meta_dockerswarm_node_address", "172.31.40.97"),
        ("__meta_dockerswarm_node_availability", "active"),
        ("__meta_dockerswarm_node_engine_version", "19.03.11"),
        ("__meta_dockerswarm_node_hostname", "ip-172-31-40-97"),
        ("__meta_dockerswarm_node_id", "qauwmifceyvqs0sipvzu8oslu"),
        ("__meta_dockerswarm_node_platform_architecture", "x86_64"),
        ("__meta_dockerswarm_node_platform_os", "linux"),
        ("__meta_dockerswarm_node_role", "manager"),
        ("__meta_dockerswarm_node_status", "ready"),
        ("__meta_dockerswarm_task_container_id", "33034b69f6fa5f808098208752fd1fe4e0e1ca86311988cea6a73b998cdc62e8"),
        ("__meta_dockerswarm_task_desired_state", "running"),
        ("__meta_dockerswarm_task_id", "t4rdm7j2y9yctbrksiwvsgpu5"),
        ("__meta_dockerswarm_task_port_publish_mode", "ingress"),
        ("__meta_dockerswarm_task_slot", "1"),
        ("__meta_dockerswarm_task_state", "running"),
        ("__meta_dockerswarm_service_id", "tgsci5gd31aai3jyudv98pqxf"),
        ("__meta_dockerswarm_service_name", "redis2"),
        ("__meta_dockerswarm_service_mode", "replicated"),
    ])];
    f(
        tasks.clone(),
        nodes_labels.clone(),
        networks_labels.clone(),
        svc_labels.clone(),
        services.clone(),
        labelss_expected.clone(),
    );
}
