#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;
#[test]
fn parse_nodes() {
    let data = r#"[
  {
    "ID": "qauwmifceyvqs0sipvzu8oslu",
    "Version": {
      "Index": 16
    },
    "Spec": {
      "Role": "manager",
      "Availability": "active"
    },
    "Description": {
      "Hostname": "ip-172-31-40-97",
      "Platform": {
        "Architecture": "x86_64",
        "OS": "linux"
      },
      "Resources": {
        "NanoCPUs": 1000000000,
        "MemoryBytes": 1026158592
      },
      "Engine": {
        "EngineVersion": "19.03.11"
      }
    },
    "Status": {
      "State": "ready",
      "Addr": "172.31.40.97"
    }
  }
]
"#;
    let want = vec![Node {
        id: "qauwmifceyvqs0sipvzu8oslu".into(),
        spec: NodeSpec { role: "manager".into(), availability: "active".into(), ..Default::default() },
        status: NodeStatus { state: "ready".into(), addr: "172.31.40.97".into(), ..Default::default() },
        description: NodeDescription {
            hostname: "ip-172-31-40-97".into(),
            platform: NodePlatform { architecture: "x86_64".into(), os: "linux".into(), ..Default::default() },
            engine: NodeEngine { engine_version: "19.03.11".into(), ..Default::default() },
            ..Default::default()
        },
        ..Default::default()
    }];
    assert_eq!(super::parse_nodes(data.as_bytes()).unwrap(), want);
}

#[test]
fn add_node_labels() {
    let nodes = vec![Node {
        id: "qauwmifceyvqs0sipvzu8oslu".into(),
        spec: NodeSpec { role: "manager".into(), availability: "active".into(), ..Default::default() },
        status: NodeStatus { state: "ready".into(), addr: "172.31.40.97".into(), ..Default::default() },
        description: NodeDescription {
            hostname: "ip-172-31-40-97".into(),
            platform: NodePlatform { architecture: "x86_64".into(), os: "linux".into(), ..Default::default() },
            engine: NodeEngine { engine_version: "19.03.11".into(), ..Default::default() },
            ..Default::default()
        },
        ..Default::default()
    }];
    let got = super::add_node_labels(&nodes, 9100);
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "172.31.40.97:9100"),
            ("__meta_dockerswarm_node_address", "172.31.40.97"),
            ("__meta_dockerswarm_node_availability", "active"),
            ("__meta_dockerswarm_node_engine_version", "19.03.11"),
            ("__meta_dockerswarm_node_hostname", "ip-172-31-40-97"),
            ("__meta_dockerswarm_node_manager_address", ""),
            ("__meta_dockerswarm_node_manager_leader", "false"),
            ("__meta_dockerswarm_node_manager_reachability", ""),
            ("__meta_dockerswarm_node_id", "qauwmifceyvqs0sipvzu8oslu"),
            ("__meta_dockerswarm_node_platform_architecture", "x86_64"),
            ("__meta_dockerswarm_node_platform_os", "linux"),
            ("__meta_dockerswarm_node_role", "manager"),
            ("__meta_dockerswarm_node_status", "ready"),
        ])],
    );
}
