#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::BTreeMap;

use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn add_network_labels() {
    let f = |networks: Vec<Network>, want: Vec<Labels<'static>>| {
        let by_id = network_labels_by_id(&networks);
        let got: Vec<_> = by_id.into_iter().collect::<BTreeMap<_, _>>().into_values().collect();
        test_equal_labelss(&got, &want);
    };
    let networks = vec![Network {
        id: "qs0hog6ldlei9ct11pr3c77v1".into(),
        ingress: true,
        scope: "swarm".into(),
        name: "ingress".into(),
        labels: BTreeMap::from([("key1".into(), "value1".into())]),
        ..Default::default()
    }];
    let want = vec![labels(&[
        ("__meta_dockerswarm_network_id", "qs0hog6ldlei9ct11pr3c77v1"),
        ("__meta_dockerswarm_network_ingress", "true"),
        ("__meta_dockerswarm_network_internal", "false"),
        ("__meta_dockerswarm_network_label_key1", "value1"),
        ("__meta_dockerswarm_network_name", "ingress"),
        ("__meta_dockerswarm_network_scope", "swarm"),
    ])];
    f(networks, want);
}

#[test]
fn parse_networks() {
    let data = r#"[
  {
    "Name": "ingress",
    "Id": "qs0hog6ldlei9ct11pr3c77v1",
    "Created": "2020-10-06T08:39:58.957083331Z",
    "Scope": "swarm",
    "Driver": "overlay",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "10.0.0.0/24",
          "Gateway": "10.0.0.1"
        }
      ]
    },
    "Internal": false,
    "Attachable": false,
    "Ingress": true,
    "ConfigFrom": {
      "Network": ""
    },
    "ConfigOnly": false,
    "Containers": null,
    "Options": {
      "com.docker.network.driver.overlay.vxlanid_list": "4096"
    },
    "Labels": {
      "key1": "value1"
    }
  },
  {
    "Name": "host",
    "Id": "317f0384d7e5f5c26304a0b04599f9f54bc08def4d0535059ece89955e9c4b7b",
    "Created": "2020-10-06T08:39:52.843373136Z",
    "Scope": "local",
    "Driver": "host",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": []
    },
    "Internal": false,
    "Attachable": false,
    "Ingress": false,
    "ConfigFrom": {
      "Network": ""
    },
    "ConfigOnly": false,
    "Containers": {},
    "Options": {},
    "Labels": {
      "key": "value"
    }
  }
]"#;
    let want = vec![
        Network {
            id: "qs0hog6ldlei9ct11pr3c77v1".into(),
            ingress: true,
            scope: "swarm".into(),
            name: "ingress".into(),
            labels: BTreeMap::from([("key1".into(), "value1".into())]),
            ..Default::default()
        },
        Network {
            id: "317f0384d7e5f5c26304a0b04599f9f54bc08def4d0535059ece89955e9c4b7b".into(),
            scope: "local".into(),
            name: "host".into(),
            labels: BTreeMap::from([("key".into(), "value".into())]),
            ..Default::default()
        },
    ];
    assert_eq!(super::parse_networks(data.as_bytes()).unwrap(), want);
}
