#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::BTreeMap;

use super::*;
use crate::discovery::testutil::{Server, labels, ok};
use crate::discoveryutil::test_equal_labelss;

#[test]
fn get_apps_list_success() {
    let srv = Server::new(|_| {
        ok(r#"{
  "apps": [
    {
      "id": "/myapp",
      "cmd": "env && sleep 60",
      "args": null,
      "user": null,
      "env": {
        "LD_LIBRARY_PATH": "/usr/local/lib/myLib"
      },
      "instances": 3,
      "cpus": 0.1,
      "mem": 5,
      "disk": 0,
      "executor": "",
      "constraints": [
        [
          "hostname",
          "UNIQUE",
          ""
        ]
      ],
      "uris": [
        "https://raw.github.com/mesosphere/marathon/master/README.md"
      ],
      "ports": [
        10013,
        10015
      ],
      "portDefinitions": [
         {
            "labels": {"pdl1":"pdl1", "pdl2":"pdl2"},
            "port": 1999
         }
      ],
      "requirePorts": false,
      "backoffSeconds": 1,
      "backoffFactor": 1.15,
      "maxLaunchDelaySeconds": 3600,
      "container": null,
      "healthChecks": [],
      "dependencies": [],
      "upgradeStrategy": {
        "minimumHealthCapacity": 1,
        "maximumOverCapacity": 1
      },
      "labels": {},
      "acceptedResourceRoles": null,
      "version": "2015-09-25T15:13:48.343Z",
      "versionInfo": {
        "lastScalingAt": "2015-09-25T15:13:48.343Z",
        "lastConfigChangeAt": "2015-09-25T15:13:48.343Z"
      },
      "tasksStaged": 0,
      "tasksRunning": 0,
      "tasksHealthy": 0,
      "tasksUnhealthy": 0,
      "deployments": [
        {
          "id": "9538079c-3898-4e32-aa31-799bf9097f74"
        }
      ]
    }
  ]
}"#)
    });
    let clients = [HttpSettings::default().new_client(".", &srv.url).unwrap()];
    let want = AppList {
        apps: vec![App {
            id: "/myapp".into(),
            port_definitions: vec![PortDefinition {
                labels: BTreeMap::from([("pdl1".into(), "pdl1".into()), ("pdl2".into(), "pdl2".into())]),
                port: 1999,
                ..Default::default()
            }],
            labels: Default::default(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(get_apps_list(&clients).unwrap(), want);
}

#[test]
fn get_app_labels() {
    let response = r#"{
    "apps": [
        {
            "id": "/app-test",
            "tasks": [
                {
                    "id": "app-test.b44e0f85-a586-11ef-b308-02429c08177d",
                    "host": "pre2",
                    "ports": [
                        20651
                    ],
                    "ipAddresses": [
                        {
                            "ipAddress": "172.17.0.12",
                            "protocol": "IPv4"
                        }
                    ]
                },
                {
                    "id": "app-test.7cbfcce5-a586-11ef-b308-02429c08177d",
                    "host": "pre3",
                    "ports": [
                        20681
                    ],
                    "ipAddresses": [
                        {
                            "ipAddress": "172.17.0.19",
                            "protocol": "IPv4"
                        }
                    ]
                },
                {
                    "id": "app-test.b0a7c3d4-a586-11ef-b308-02429c08177d",
                    "host": "pre1",
                    "ports": [
                        20337
                    ],
                    "ipAddresses": [
                        {
                            "ipAddress": "172.17.0.13",
                            "protocol": "IPv4"
                        }
                    ]
                },
                {
                    "id": "app-test.7c26c12c-a586-11ef-b308-02429c08177d",
                    "host": "pre2",
                    "ports": [
                        20668
                    ],
                    "ipAddresses": [
                        {
                            "ipAddress": "172.17.0.9",
                            "protocol": "IPv4"
                        }
                    ]
                }
            ],
            "tasksRunning": 4,
            "labels": {
                "HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE": "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                "HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH": "/app-test",
                "HAPROXY_0_PATH": "-i /app-test",
                "HAPROXY_0_VHOST": "pre1,pre2,pre3,pre4,pre1:9000,pre",
                "HAPROXY_GROUP": "local",
                "micrometer_prometheus": "/actuator/prometheus"
            },
            "container": {
                "docker": {
                    "image": "docker.local/app-test:1.0.0",
                    "portMappings": null
                },
                "portMappings": [
                    {
                        "labels": {
							"portMappingsLabel1": "portMappingsValue1"
						},
                        "containerPort": 8080,
                        "hostPort": 0,
                        "servicePort": 11002
                    }
                ]
            },
            "portDefinitions": [],
            "networks": [
                {
                    "name": "",
                    "mode": "container/bridge"
                }
            ],
            "requirePorts": false
        },
{
            "id": "/app-test-for-port-definition",
            "tasks": [
                {
                    "id": "app-test.b44e0f85-a586-11ef-b308-02429c08177d",
                    "host": "pre2",
                    "ports": [
                        20651
                    ],
                    "ipAddresses": [
                        {
                            "ipAddress": "172.17.0.12",
                            "protocol": "IPv4"
                        }
                    ]
                }
            ],
            "tasksRunning": 1,
            "labels": {
                "HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE": "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                "HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH": "/app-test",
                "HAPROXY_0_PATH": "-i /app-test",
                "HAPROXY_0_VHOST": "pre1,pre2,pre3,pre4,pre1:9000,pre",
                "HAPROXY_GROUP": "local",
                "micrometer_prometheus": "/actuator/prometheus"
            },
            "container": {
                "docker": {
                    "image": "docker.local/app-test:1.0.0",
                    "portMappings": null
                },
                "portMappings": []
            },
            "portDefinitions": [
				{
					"port" : 9091,
					"name" : "prometheus",
					"labels": {
						"metrics": "/metrics"
					}
				}
			],
            "networks": [
                {
                    "name": "",
                    "mode": "container/bridge"
                }
            ],
            "requirePorts": false
        }
    ]
}"#;
    let apps: AppList = from_json(response.as_bytes()).unwrap();
    test_equal_labelss(
        &apps_labels(&apps),
        &[
            labels(&[
                ("__address__", "pre2:20651"),
                ("__meta_marathon_app", "/app-test"),
                (
                    "__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE",
                    "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                ),
                ("__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH", "/app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_PATH", "-i /app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_VHOST", "pre1,pre2,pre3,pre4,pre1:9000,pre"),
                ("__meta_marathon_app_label_HAPROXY_GROUP", "local"),
                ("__meta_marathon_app_label_micrometer_prometheus", "/actuator/prometheus"),
                ("__meta_marathon_image", "docker.local/app-test:1.0.0"),
                ("__meta_marathon_port_index", "0"),
                ("__meta_marathon_task", "app-test.b44e0f85-a586-11ef-b308-02429c08177d"),
                ("__meta_marathon_port_mapping_label_portMappingsLabel1", "portMappingsValue1"),
            ]),
            labels(&[
                ("__address__", "pre3:20681"),
                ("__meta_marathon_app", "/app-test"),
                (
                    "__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE",
                    "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                ),
                ("__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH", "/app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_PATH", "-i /app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_VHOST", "pre1,pre2,pre3,pre4,pre1:9000,pre"),
                ("__meta_marathon_app_label_HAPROXY_GROUP", "local"),
                ("__meta_marathon_app_label_micrometer_prometheus", "/actuator/prometheus"),
                ("__meta_marathon_image", "docker.local/app-test:1.0.0"),
                ("__meta_marathon_port_index", "0"),
                ("__meta_marathon_task", "app-test.7cbfcce5-a586-11ef-b308-02429c08177d"),
                ("__meta_marathon_port_mapping_label_portMappingsLabel1", "portMappingsValue1"),
            ]),
            labels(&[
                ("__address__", "pre1:20337"),
                ("__meta_marathon_app", "/app-test"),
                (
                    "__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE",
                    "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                ),
                ("__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH", "/app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_PATH", "-i /app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_VHOST", "pre1,pre2,pre3,pre4,pre1:9000,pre"),
                ("__meta_marathon_app_label_HAPROXY_GROUP", "local"),
                ("__meta_marathon_app_label_micrometer_prometheus", "/actuator/prometheus"),
                ("__meta_marathon_image", "docker.local/app-test:1.0.0"),
                ("__meta_marathon_port_index", "0"),
                ("__meta_marathon_task", "app-test.b0a7c3d4-a586-11ef-b308-02429c08177d"),
                ("__meta_marathon_port_mapping_label_portMappingsLabel1", "portMappingsValue1"),
            ]),
            labels(&[
                ("__address__", "pre2:20668"),
                ("__meta_marathon_app", "/app-test"),
                (
                    "__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE",
                    "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                ),
                ("__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH", "/app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_PATH", "-i /app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_VHOST", "pre1,pre2,pre3,pre4,pre1:9000,pre"),
                ("__meta_marathon_app_label_HAPROXY_GROUP", "local"),
                ("__meta_marathon_app_label_micrometer_prometheus", "/actuator/prometheus"),
                ("__meta_marathon_image", "docker.local/app-test:1.0.0"),
                ("__meta_marathon_port_index", "0"),
                ("__meta_marathon_task", "app-test.7c26c12c-a586-11ef-b308-02429c08177d"),
                ("__meta_marathon_port_mapping_label_portMappingsLabel1", "portMappingsValue1"),
            ]),
            labels(&[
                ("__address__", "pre2:20651"),
                ("__meta_marathon_app", "/app-test-for-port-definition"),
                (
                    "__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_GLUE",
                    "  reqirep  \"^([^ :]*)\\ {proxypath}/?(.*)\" \"\\1\\ /\\2\"\n",
                ),
                ("__meta_marathon_app_label_HAPROXY_0_HTTP_BACKEND_PROXYPASS_PATH", "/app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_PATH", "-i /app-test"),
                ("__meta_marathon_app_label_HAPROXY_0_VHOST", "pre1,pre2,pre3,pre4,pre1:9000,pre"),
                ("__meta_marathon_app_label_HAPROXY_GROUP", "local"),
                ("__meta_marathon_app_label_micrometer_prometheus", "/actuator/prometheus"),
                ("__meta_marathon_image", "docker.local/app-test:1.0.0"),
                ("__meta_marathon_port_index", "0"),
                ("__meta_marathon_task", "app-test.b44e0f85-a586-11ef-b308-02429c08177d"),
                ("__meta_marathon_port_definition_label_metrics", "/metrics"),
            ]),
        ],
    );
}
