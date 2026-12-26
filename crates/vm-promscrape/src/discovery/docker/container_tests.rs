#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::{BTreeMap, HashMap};

use super::super::network::{network_labels_by_id, parse_networks};
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn parse_containers() {
    let data = r#"[
  {
    "Id": "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700",
    "Names": [
      "/crow-server"
    ],
    "ImageID": "sha256:11045371758ccf9468d807d53d1e1faa100c8ebabe87296bc107d52bdf983378",
    "Created": 1624440429,
    "Ports": [
      {
        "IP": "0.0.0.0",
        "PrivatePort": 8080,
        "PublicPort": 18081,
        "Type": "tcp"
      }
    ],
    "Labels": {
      "com.docker.compose.config-hash": "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec",
      "com.docker.compose.container-number": "1",
      "com.docker.compose.oneoff": "False",
      "com.docker.compose.project": "crowserver",
      "com.docker.compose.service": "crow-server",
      "com.docker.compose.version": "1.11.2"
    },
    "State": "running",
    "Status": "Up 2 hours",
    "HostConfig": {
      "NetworkMode": "bridge"
    },
    "NetworkSettings": {
      "Networks": {
        "bridge": {
          "IPAMConfig": null,
          "Links": null,
          "Aliases": null,
          "NetworkID": "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634",
          "EndpointID": "2bcd751c98578ad1ce3d6798077a3e110535f3dcb0b0735cc84bd1e03905d907",
          "Gateway": "172.17.0.1",
          "IPAddress": "172.17.0.2",
          "IPPrefixLen": 16,
          "IPv6Gateway": "",
          "GlobalIPv6Address": "",
          "GlobalIPv6PrefixLen": 0,
          "DriverOpts": null
        }
      }
    }
  },
  {
    "Id": "0e0f72a6eb7d9fb443f0426a66f7b8dd7d3283ab7e3a308b2bed584ac03a33dc",
    "Names": [
      "/crow-web"
    ],
    "ImageID": "sha256:36e04dd2f67950179ab62a4ebd1b8b741232263fa1f210496a53335d5820b3af",
    "Created": 1618302442,
    "Ports": [
      {
        "IP": "0.0.0.0",
        "PrivatePort": 8080,
        "PublicPort": 18082,
        "Type": "tcp"
      }
    ],
    "Labels": {
      "com.docker.compose.config-hash": "d99ebd0fde8512366c2d78c367e95ddc74528bb60b7cf0c991c9f4835981e00e",
      "com.docker.compose.container-number": "1",
      "com.docker.compose.oneoff": "False",
      "com.docker.compose.project": "crowweb",
      "com.docker.compose.service": "crow-web",
      "com.docker.compose.version": "1.11.2"
    },
    "State": "running",
    "Status": "Up 2 months",
    "HostConfig": {
      "NetworkMode": "bridge"
    },
    "NetworkSettings": {
      "Networks": {
        "bridge": {
          "IPAMConfig": null,
          "Links": null,
          "Aliases": null,
          "NetworkID": "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634",
          "EndpointID": "78d751dfa31923d73e001e5dc5751ad6f9f5ffeb88056fc950f0a952d7f24302",
          "Gateway": "172.17.0.1",
          "IPAddress": "172.17.0.3",
          "IPPrefixLen": 16,
          "IPv6Gateway": "",
          "GlobalIPv6Address": "",
          "GlobalIPv6PrefixLen": 0,
          "DriverOpts": null
        }
      }
    }
  }
]"#;
    let want = vec![
        Container {
            id: "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700".into(),
            names: vec!["/crow-server".into()],
            labels: BTreeMap::from([
                (
                    "com.docker.compose.config-hash".into(),
                    "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec".into(),
                ),
                ("com.docker.compose.container-number".into(), "1".into()),
                ("com.docker.compose.oneoff".into(), "False".into()),
                ("com.docker.compose.project".into(), "crowserver".into()),
                ("com.docker.compose.service".into(), "crow-server".into()),
                ("com.docker.compose.version".into(), "1.11.2".into()),
            ]),
            ports: vec![ContainerPort {
                ip: "0.0.0.0".into(),
                private_port: 8080,
                public_port: 18081,
                r#type: "tcp".into(),
                ..Default::default()
            }],
            host_config: ContainerHostConfig { network_mode: "bridge".into(), ..Default::default() },
            network_settings: ContainerNetworkSettings {
                networks: BTreeMap::from([(
                    "bridge".into(),
                    ContainerNetwork {
                        ip_address: "172.17.0.2".into(),
                        network_id: "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
            ..Default::default()
        },
        Container {
            id: "0e0f72a6eb7d9fb443f0426a66f7b8dd7d3283ab7e3a308b2bed584ac03a33dc".into(),
            names: vec!["/crow-web".into()],
            labels: BTreeMap::from([
                (
                    "com.docker.compose.config-hash".into(),
                    "d99ebd0fde8512366c2d78c367e95ddc74528bb60b7cf0c991c9f4835981e00e".into(),
                ),
                ("com.docker.compose.container-number".into(), "1".into()),
                ("com.docker.compose.oneoff".into(), "False".into()),
                ("com.docker.compose.project".into(), "crowweb".into()),
                ("com.docker.compose.service".into(), "crow-web".into()),
                ("com.docker.compose.version".into(), "1.11.2".into()),
            ]),
            ports: vec![ContainerPort {
                ip: "0.0.0.0".into(),
                private_port: 8080,
                public_port: 18082,
                r#type: "tcp".into(),
                ..Default::default()
            }],
            host_config: ContainerHostConfig { network_mode: "bridge".into(), ..Default::default() },
            network_settings: ContainerNetworkSettings {
                networks: BTreeMap::from([(
                    "bridge".into(),
                    ContainerNetwork {
                        ip_address: "172.17.0.3".into(),
                        network_id: "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    assert_eq!(super::parse_containers(data.as_bytes()).unwrap(), want);
}

#[test]
fn add_container_labels() {
    let f = |c: Container, network_labels: HashMap<String, Labels<'static>>, want: Vec<Labels<'static>>| {
        let got = add_containers_labels(&[c], &network_labels, 8012, "foobar", false);
        test_equal_labelss(&got, &want);
    };
    let data = r#"[
  {
    "Name": "host",
    "Id": "6a1989488dcb847c052eda939924d997457d5ecd994f76f35472996c4c75279a",
    "Created": "2020-08-18T17:18:18.439033107+08:00",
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
    "Labels": {}
  },
  {
    "Name": "none",
    "Id": "c9668d06973d976527e913ba207a3819275649f347390379ec8356db375cfde3",
    "Created": "2020-08-18T17:18:18.428827132+08:00",
    "Scope": "local",
    "Driver": "null",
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
    "Labels": {}
  },
  {
    "Name": "bridge",
    "Id": "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634",
    "Created": "2021-03-18T14:36:04.290821903+08:00",
    "Scope": "local",
    "Driver": "bridge",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "172.17.0.0/16",
          "Gateway": "172.17.0.1"
        }
      ]
    },
    "Internal": false,
    "Attachable": false,
    "Ingress": false,
    "ConfigFrom": {
      "Network": ""
    },
    "ConfigOnly": false,
    "Containers": {},
    "Options": {
      "com.docker.network.bridge.default_bridge": "true",
      "com.docker.network.bridge.enable_icc": "true",
      "com.docker.network.bridge.enable_ip_masquerade": "true",
      "com.docker.network.bridge.host_binding_ipv4": "0.0.0.0",
      "com.docker.network.bridge.name": "docker0",
      "com.docker.network.driver.mtu": "1500"
    },
    "Labels": {}
  }
]"#;
    let networks = parse_networks(data.as_bytes()).unwrap();
    let network_labels = network_labels_by_id(&networks);
    let c = Container {
        id: "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700".into(),
        names: vec!["/crow-server".into()],
        labels: BTreeMap::from([
            (
                "com.docker.compose.config-hash".into(),
                "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec".into(),
            ),
            ("com.docker.compose.container-number".into(), "1".into()),
            ("com.docker.compose.oneoff".into(), "False".into()),
            ("com.docker.compose.project".into(), "crowserver".into()),
            ("com.docker.compose.service".into(), "crow-server".into()),
            ("com.docker.compose.version".into(), "1.11.2".into()),
        ]),
        host_config: ContainerHostConfig { network_mode: "bridge".into(), ..Default::default() },
        network_settings: ContainerNetworkSettings {
            networks: BTreeMap::from([(
                "host".into(),
                ContainerNetwork {
                    ip_address: "172.17.0.2".into(),
                    network_id: "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634".into(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        },
        ..Default::default()
    };
    let labelss_expected = vec![labels(&[
        ("__address__", "172.17.0.2:8012"),
        ("__meta_docker_container_id", "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700"),
        (
            "__meta_docker_container_label_com_docker_compose_config_hash",
            "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec",
        ),
        ("__meta_docker_container_label_com_docker_compose_container_number", "1"),
        ("__meta_docker_container_label_com_docker_compose_oneoff", "False"),
        ("__meta_docker_container_label_com_docker_compose_project", "crowserver"),
        ("__meta_docker_container_label_com_docker_compose_service", "crow-server"),
        ("__meta_docker_container_label_com_docker_compose_version", "1.11.2"),
        ("__meta_docker_container_name", "/crow-server"),
        ("__meta_docker_container_network_mode", "bridge"),
        ("__meta_docker_network_id", "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634"),
        ("__meta_docker_network_ingress", "false"),
        ("__meta_docker_network_internal", "false"),
        ("__meta_docker_network_ip", "172.17.0.2"),
        ("__meta_docker_network_name", "bridge"),
        ("__meta_docker_network_scope", "local"),
    ])];
    f(c.clone(), network_labels.clone(), labelss_expected.clone());
    let c = Container {
        id: "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700".into(),
        names: vec!["/crow-server".into()],
        labels: BTreeMap::from([
            (
                "com.docker.compose.config-hash".into(),
                "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec".into(),
            ),
            ("com.docker.compose.container-number".into(), "1".into()),
            ("com.docker.compose.oneoff".into(), "False".into()),
            ("com.docker.compose.project".into(), "crowserver".into()),
            ("com.docker.compose.service".into(), "crow-server".into()),
            ("com.docker.compose.version".into(), "1.11.2".into()),
        ]),
        host_config: ContainerHostConfig { network_mode: "host".into(), ..Default::default() },
        network_settings: ContainerNetworkSettings {
            networks: BTreeMap::from([(
                "host".into(),
                ContainerNetwork {
                    ip_address: "172.17.0.2".into(),
                    network_id: "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634".into(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        },
        ..Default::default()
    };
    let labelss_expected = vec![labels(&[
        ("__address__", "foobar"),
        ("__meta_docker_container_id", "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700"),
        (
            "__meta_docker_container_label_com_docker_compose_config_hash",
            "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec",
        ),
        ("__meta_docker_container_label_com_docker_compose_container_number", "1"),
        ("__meta_docker_container_label_com_docker_compose_oneoff", "False"),
        ("__meta_docker_container_label_com_docker_compose_project", "crowserver"),
        ("__meta_docker_container_label_com_docker_compose_service", "crow-server"),
        ("__meta_docker_container_label_com_docker_compose_version", "1.11.2"),
        ("__meta_docker_container_name", "/crow-server"),
        ("__meta_docker_container_network_mode", "host"),
        ("__meta_docker_network_id", "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634"),
        ("__meta_docker_network_ingress", "false"),
        ("__meta_docker_network_internal", "false"),
        ("__meta_docker_network_ip", "172.17.0.2"),
        ("__meta_docker_network_name", "bridge"),
        ("__meta_docker_network_scope", "local"),
    ])];
    f(c.clone(), network_labels.clone(), labelss_expected.clone());
    let c = Container {
        id: "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700".into(),
        names: vec!["/crow-server".into()],
        labels: BTreeMap::from([
            (
                "com.docker.compose.config-hash".into(),
                "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec".into(),
            ),
            ("com.docker.compose.container-number".into(), "1".into()),
            ("com.docker.compose.oneoff".into(), "False".into()),
            ("com.docker.compose.project".into(), "crowserver".into()),
            ("com.docker.compose.service".into(), "crow-server".into()),
            ("com.docker.compose.version".into(), "1.11.2".into()),
        ]),
        ports: vec![ContainerPort {
            ip: "0.0.0.0".into(),
            private_port: 8080,
            public_port: 18081,
            r#type: "tcp".into(),
            ..Default::default()
        }],
        host_config: ContainerHostConfig { network_mode: "bridge".into(), ..Default::default() },
        network_settings: ContainerNetworkSettings {
            networks: BTreeMap::from([(
                "bridge".into(),
                ContainerNetwork {
                    ip_address: "172.17.0.2".into(),
                    network_id: "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634".into(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        },
        ..Default::default()
    };
    let labelss_expected = vec![labels(&[
        ("__address__", "172.17.0.2:8080"),
        ("__meta_docker_container_id", "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700"),
        (
            "__meta_docker_container_label_com_docker_compose_config_hash",
            "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec",
        ),
        ("__meta_docker_container_label_com_docker_compose_container_number", "1"),
        ("__meta_docker_container_label_com_docker_compose_oneoff", "False"),
        ("__meta_docker_container_label_com_docker_compose_project", "crowserver"),
        ("__meta_docker_container_label_com_docker_compose_service", "crow-server"),
        ("__meta_docker_container_label_com_docker_compose_version", "1.11.2"),
        ("__meta_docker_container_name", "/crow-server"),
        ("__meta_docker_container_network_mode", "bridge"),
        ("__meta_docker_network_id", "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634"),
        ("__meta_docker_network_ingress", "false"),
        ("__meta_docker_network_internal", "false"),
        ("__meta_docker_network_ip", "172.17.0.2"),
        ("__meta_docker_network_name", "bridge"),
        ("__meta_docker_network_scope", "local"),
        ("__meta_docker_port_private", "8080"),
        ("__meta_docker_port_public", "18081"),
        ("__meta_docker_port_public_ip", "0.0.0.0"),
    ])];
    f(c.clone(), network_labels.clone(), labelss_expected.clone());
    let data = r#"[
  {
    "Name": "bridge",
    "Id": "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634",
    "Created": "2021-03-18T14:36:04.290821903+08:00",
    "Scope": "local",
    "Driver": "bridge",
    "EnableIPv6": true,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "fc00::/64",
          "Gateway": "fc00::1"
        }
      ]
    },
    "Internal": false,
    "Attachable": false,
    "Ingress": false,
    "ConfigFrom": {
      "Network": ""
    },
    "ConfigOnly": false,
    "Containers": {},
    "Options": {
      "com.docker.network.bridge.default_bridge": "true",
      "com.docker.network.bridge.enable_icc": "true",
      "com.docker.network.bridge.enable_ip_masquerade": "true",
      "com.docker.network.bridge.host_binding_ipv4": "0.0.0.0",
      "com.docker.network.bridge.name": "docker0",
      "com.docker.network.driver.mtu": "1500"
    },
    "Labels": {}
  }
]"#;
    let networks = parse_networks(data.as_bytes()).unwrap();
    let network_labels = network_labels_by_id(&networks);
    let c = Container {
        id: "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700".into(),
        names: vec!["/crow-server".into()],
        labels: BTreeMap::from([
            (
                "com.docker.compose.config-hash".into(),
                "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec".into(),
            ),
            ("com.docker.compose.container-number".into(), "1".into()),
            ("com.docker.compose.oneoff".into(), "False".into()),
            ("com.docker.compose.project".into(), "crowserver".into()),
            ("com.docker.compose.service".into(), "crow-server".into()),
            ("com.docker.compose.version".into(), "1.11.2".into()),
        ]),
        host_config: ContainerHostConfig { network_mode: "bridge".into(), ..Default::default() },
        network_settings: ContainerNetworkSettings {
            networks: BTreeMap::from([(
                "bridge".into(),
                ContainerNetwork {
                    global_ipv6_address: "fc00::2".into(),
                    network_id: "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634".into(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        },
        ..Default::default()
    };
    let labelss_expected = vec![labels(&[
        ("__address__", "[fc00::2]:8012"),
        ("__meta_docker_container_id", "90bc3b31aa13da5c0b11af2e228d54b38428a84e25d4e249ae9e9c95e51a0700"),
        (
            "__meta_docker_container_label_com_docker_compose_config_hash",
            "c9f0bd5bb31921f94cff367d819a30a0cc08d4399080897a6c5cd74b983156ec",
        ),
        ("__meta_docker_container_label_com_docker_compose_container_number", "1"),
        ("__meta_docker_container_label_com_docker_compose_oneoff", "False"),
        ("__meta_docker_container_label_com_docker_compose_project", "crowserver"),
        ("__meta_docker_container_label_com_docker_compose_service", "crow-server"),
        ("__meta_docker_container_label_com_docker_compose_version", "1.11.2"),
        ("__meta_docker_container_name", "/crow-server"),
        ("__meta_docker_container_network_mode", "bridge"),
        ("__meta_docker_network_id", "1dd8d1a8bef59943345c7231d7ce8268333ff5a8c5b3c94881e6b4742b447634"),
        ("__meta_docker_network_ingress", "false"),
        ("__meta_docker_network_internal", "false"),
        ("__meta_docker_network_ip", "fc00::2"),
        ("__meta_docker_network_name", "bridge"),
        ("__meta_docker_network_scope", "local"),
    ])];
    f(c.clone(), network_labels.clone(), labelss_expected.clone());
}
