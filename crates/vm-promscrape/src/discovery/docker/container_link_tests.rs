use super::super::network::{network_labels_by_id, parse_networks};
use super::*;
use crate::discovery::testutil::labels;

/// Both sides in the order of their label texts, like Go's `sortLabelss`.
#[track_caller]
fn test_equal_sorted(mut got: Vec<Labels<'static>>, mut want: Vec<Labels<'static>>) {
    got.iter_mut().for_each(Labels::sort);
    got.sort_by_key(|l| l.to_json());
    want.sort_by_key(|l| l.to_json());
    assert_eq!(got, want, "unexpected labels");
}

#[test]
fn docker_multi_network_labels() {
    let network_json = r#"[
  {
    "Name": "dockersd_private",
    "Id": "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601",
    "Created": "2022-03-25T09:21:17.718370976+08:00",
    "Scope": "local",
    "Driver": "bridge",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "172.20.0.1/16"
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
    "Options": {},
    "Labels": {}
  },
  {
    "Name": "dockersd_private1",
    "Id": "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8",
    "Created": "2022-03-25T09:21:17.718370976+08:00",
    "Scope": "local",
    "Driver": "bridge",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "172.21.0.1/16"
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
    "Options": {},
    "Labels": {}
  }
]"#;
    let container_json = r#"[
  {
    "Id": "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f",
    "Names": [
      "/dockersd_multi_networks"
    ],
    "Image": "mysql:5.7.29",
    "ImageID": "sha256:16ae2f4625ba63a250462bedeece422e741de9f0caf3b1d89fd5b257aca80cd1",
    "Command": "mysqld",
    "Created": 1616273136,
    "Ports": [
      {
        "PrivatePort": 3306,
        "Type": "tcp"
      },
      {
        "PrivatePort": 33060,
        "Type": "tcp"
      }
    ],
    "Labels": {
      "com.docker.compose.project": "dockersd",
      "com.docker.compose.service": "mysql",
      "com.docker.compose.version": "2.2.2"
    },
    "State": "running",
    "Status": "Up 40 seconds",
    "HostConfig": {
      "NetworkMode": "dockersd_private_none"
    },
    "NetworkSettings": {
      "Networks": {
        "dockersd_private": {
          "IPAMConfig": null,
          "Links": null,
          "Aliases": null,
          "NetworkID": "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601",
          "EndpointID": "972d6807997369605ace863af58de6cb90c787a5bf2ffc4105662d393ae539b7",
          "Gateway": "172.20.0.1",
          "IPAddress": "172.20.0.3",
          "IPPrefixLen": 16,
          "IPv6Gateway": "",
          "GlobalIPv6Address": "",
          "GlobalIPv6PrefixLen": 0,
          "MacAddress": "02:42:ac:14:00:02",
          "DriverOpts": null
        },
        "dockersd_private1": {
          "IPAMConfig": {},
          "Links": null,
          "Aliases": [
            "mysql",
            "mysql",
            "f9ade4b83199"
          ],
          "NetworkID": "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8",
          "EndpointID": "91a98405344ee1cb7d977cafabe634837876651544b32da20a5e0155868e6f5f",
          "Gateway": "172.21.0.1",
          "IPAddress": "172.21.0.3",
          "IPPrefixLen": 24,
          "IPv6Gateway": "",
          "GlobalIPv6Address": "",
          "GlobalIPv6PrefixLen": 0,
          "MacAddress": "02:42:ac:15:00:02",
          "DriverOpts": null
        }
      }
    },
    "Mounts": []
  }
]
"#;
    let networks = parse_networks(network_json.as_bytes()).unwrap();
    let network_labels = network_labels_by_id(&networks);
    let containers = super::parse_containers(container_json.as_bytes()).unwrap();
    let labelss_expected = vec![
        labels(&[
            ("__address__", "172.20.0.3:3306"),
            ("__meta_docker_container_id", "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_multi_networks"),
            ("__meta_docker_container_network_mode", "dockersd_private_none"),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.3"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "3306"),
        ]),
        labels(&[
            ("__address__", "172.20.0.3:33060"),
            ("__meta_docker_container_id", "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_multi_networks"),
            ("__meta_docker_container_network_mode", "dockersd_private_none"),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.3"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "33060"),
        ]),
        labels(&[
            ("__address__", "172.21.0.3:3306"),
            ("__meta_docker_container_id", "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_multi_networks"),
            ("__meta_docker_container_network_mode", "dockersd_private_none"),
            ("__meta_docker_network_id", "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.21.0.3"),
            ("__meta_docker_network_name", "dockersd_private1"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "3306"),
        ]),
        labels(&[
            ("__address__", "172.21.0.3:33060"),
            ("__meta_docker_container_id", "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_multi_networks"),
            ("__meta_docker_container_network_mode", "dockersd_private_none"),
            ("__meta_docker_network_id", "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.21.0.3"),
            ("__meta_docker_network_name", "dockersd_private1"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "33060"),
        ]),
    ];
    let labelss = add_containers_labels(&containers, &network_labels, 80, "localhost", false);
    test_equal_sorted(labelss, labelss_expected);
    let labelss_expected = vec![
        labels(&[
            ("__address__", "172.20.0.3:3306"),
            ("__meta_docker_container_id", "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_multi_networks"),
            ("__meta_docker_container_network_mode", "dockersd_private_none"),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.3"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "3306"),
        ]),
        labels(&[
            ("__address__", "172.20.0.3:33060"),
            ("__meta_docker_container_id", "f84b2a0cfaa58d9e70b0657e2b3c6f44f0e973de4163a871299b4acf127b224f"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_multi_networks"),
            ("__meta_docker_container_network_mode", "dockersd_private_none"),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.3"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "33060"),
        ]),
    ];
    let labelss = add_containers_labels(&containers, &network_labels, 80, "localhost", true);
    test_equal_sorted(labelss, labelss_expected);
}

#[test]
fn docker_linked_network_settings() {
    let network_json = r#"[
  {
    "Name": "dockersd_private",
    "Id": "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601",
    "Created": "2022-03-25T09:21:17.718370976+08:00",
    "Scope": "local",
    "Driver": "bridge",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "172.20.0.1/16"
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
    "Options": {},
    "Labels": {}
  },
  {
    "Name": "dockersd_private1",
    "Id": "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8",
    "Created": "2022-03-25T09:21:17.718370976+08:00",
    "Scope": "local",
    "Driver": "bridge",
    "EnableIPv6": false,
    "IPAM": {
      "Driver": "default",
      "Options": null,
      "Config": [
        {
          "Subnet": "172.21.0.1/16"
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
    "Options": {},
    "Labels": {}
  }
]"#;
    let container_json = r#"[
{
    "Id": "f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8",
    "Names": [
      "/dockersd_mysql"
    ],
    "Image": "mysql:5.7.29",
    "ImageID": "sha256:5d9483f9a7b21c87e0f5b9776c3e06567603c28c0062013eda127c968175f5e8",
    "Command": "mysqld",
    "Created": 1616273136,
    "Ports": [
      {
        "PrivatePort": 3306,
        "Type": "tcp"
      },
      {
        "PrivatePort": 33060,
        "Type": "tcp"
      }
    ],
    "Labels": {
      "com.docker.compose.project": "dockersd",
      "com.docker.compose.service": "mysql",
      "com.docker.compose.version": "2.2.2"
    },
    "State": "running",
    "Status": "Up 40 seconds",
    "HostConfig": {
      "NetworkMode": "dockersd_private"
    },
    "NetworkSettings": {
      "Networks": {
        "dockersd_private": {
          "IPAMConfig": null,
          "Links": null,
          "Aliases": null,
          "NetworkID": "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601",
          "EndpointID": "80f8a61b37701a9991bb98c75ddd23fd9b7c16b5575ca81343f6b44ff4a2a9d9",
          "Gateway": "172.20.0.1",
          "IPAddress": "172.20.0.2",
          "IPPrefixLen": 16,
          "IPv6Gateway": "",
          "GlobalIPv6Address": "",
          "GlobalIPv6PrefixLen": 0,
          "MacAddress": "02:42:ac:14:00:0a",
          "DriverOpts": null
        },
        "dockersd_private1": {
          "IPAMConfig": {},
          "Links": null,
          "Aliases": [
            "mysql",
            "mysql",
            "f9ade4b83199"
          ],
          "NetworkID": "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8",
          "EndpointID": "f80921d10e78c99a5907705aae75befea40c3d3e9f820e66ab392f7274be16b8",
          "Gateway": "172.21.0.1",
          "IPAddress": "172.21.0.2",
          "IPPrefixLen": 24,
          "IPv6Gateway": "",
          "GlobalIPv6Address": "",
          "GlobalIPv6PrefixLen": 0,
          "MacAddress": "02:42:ac:15:00:02",
          "DriverOpts": null
        }
      }
    },
    "Mounts": []
  },
  {
    "Id": "59bf76e8816af98856b90dd619c91027145ca501043b1c51756d03b085882e06",
    "Names": [
      "/dockersd_mysql_exporter"
    ],
    "Image": "prom/mysqld-exporter:latest",
    "ImageID": "sha256:121b8a7cd0525dd89aaec58ad7d34c3bb3714740e5a67daf6510ccf71ab219a9",
    "Command": "/bin/mysqld_exporter",
    "Created": 1616273136,
    "Ports": [
      {
        "PrivatePort": 9104,
        "Type": "tcp"
      }
    ],
    "Labels": {
      "com.docker.compose.project": "dockersd",
      "com.docker.compose.service": "mysqlexporter",
      "com.docker.compose.version": "2.2.2",
      "maintainer": "The Prometheus Authors <prometheus-developers@googlegroups.com>"
    },
    "State": "running",
    "Status": "Up 40 seconds",
    "HostConfig": {
      "NetworkMode": "container:f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8"
    },
    "NetworkSettings": {
      "Networks": {}
    },
    "Mounts": []
  }
]
"#;
    let networks = parse_networks(network_json.as_bytes()).unwrap();
    let network_labels = network_labels_by_id(&networks);
    let containers = super::parse_containers(container_json.as_bytes()).unwrap();
    let labelss_expected = vec![
        labels(&[
            ("__address__", "172.20.0.2:3306"),
            ("__meta_docker_container_id", "f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_mysql"),
            ("__meta_docker_container_network_mode", "dockersd_private"),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.2"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "3306"),
        ]),
        labels(&[
            ("__address__", "172.20.0.2:33060"),
            ("__meta_docker_container_id", "f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_mysql"),
            ("__meta_docker_container_network_mode", "dockersd_private"),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.2"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "33060"),
        ]),
        labels(&[
            ("__address__", "172.21.0.2:3306"),
            ("__meta_docker_container_id", "f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_mysql"),
            ("__meta_docker_container_network_mode", "dockersd_private"),
            ("__meta_docker_network_id", "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.21.0.2"),
            ("__meta_docker_network_name", "dockersd_private1"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "3306"),
        ]),
        labels(&[
            ("__address__", "172.21.0.2:33060"),
            ("__meta_docker_container_id", "f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysql"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            ("__meta_docker_container_name", "/dockersd_mysql"),
            ("__meta_docker_container_network_mode", "dockersd_private"),
            ("__meta_docker_network_id", "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.21.0.2"),
            ("__meta_docker_network_name", "dockersd_private1"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "33060"),
        ]),
        labels(&[
            ("__address__", "172.20.0.2:9104"),
            ("__meta_docker_container_id", "59bf76e8816af98856b90dd619c91027145ca501043b1c51756d03b085882e06"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysqlexporter"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            (
                "__meta_docker_container_label_maintainer",
                "The Prometheus Authors <prometheus-developers@googlegroups.com>",
            ),
            ("__meta_docker_container_name", "/dockersd_mysql_exporter"),
            (
                "__meta_docker_container_network_mode",
                "container:f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8",
            ),
            ("__meta_docker_network_id", "e804771e55254a360fdb70dfdd78d3610fdde231b14ef2f837a00ac1eeb9e601"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.20.0.2"),
            ("__meta_docker_network_name", "dockersd_private"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "9104"),
        ]),
        labels(&[
            ("__address__", "172.21.0.2:9104"),
            ("__meta_docker_container_id", "59bf76e8816af98856b90dd619c91027145ca501043b1c51756d03b085882e06"),
            ("__meta_docker_container_label_com_docker_compose_project", "dockersd"),
            ("__meta_docker_container_label_com_docker_compose_service", "mysqlexporter"),
            ("__meta_docker_container_label_com_docker_compose_version", "2.2.2"),
            (
                "__meta_docker_container_label_maintainer",
                "The Prometheus Authors <prometheus-developers@googlegroups.com>",
            ),
            ("__meta_docker_container_name", "/dockersd_mysql_exporter"),
            (
                "__meta_docker_container_network_mode",
                "container:f9ade4b83199d6f83020b7c0bfd1e8281b19dbf9e6cef2cf89bc45c8f8d20fe8",
            ),
            ("__meta_docker_network_id", "bfcf66a6b64f7d518f009e34290dc3f3c66a08164257ad1afc3bd31d75f656e8"),
            ("__meta_docker_network_ingress", "false"),
            ("__meta_docker_network_internal", "false"),
            ("__meta_docker_network_ip", "172.21.0.2"),
            ("__meta_docker_network_name", "dockersd_private1"),
            ("__meta_docker_network_scope", "local"),
            ("__meta_docker_port_private", "9104"),
        ]),
    ];
    let labelss = add_containers_labels(&containers, &network_labels, 80, "localhost", false);
    test_equal_sorted(labelss, labelss_expected);
}
