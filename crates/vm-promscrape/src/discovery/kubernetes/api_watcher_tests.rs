// Generated from api_watcher_test.go; the helpers are hand-written.
use super::{SdConfig, Selector};
use crate::discovery::SdConfig as _;
use crate::discovery::kubernetes::testutil::{Case, api_server, run_case, swc_func};
use crate::discovery::testutil::{Server, wait_for};

#[test]
fn get_api_paths_with_namespaces() {
    let f = |role: &str, namespaces: &[String], selectors: &[Selector], want: &[String]| {
        assert_eq!(super::watcher::get_api_paths_with_namespaces(role, namespaces, selectors), want, "role={role}");
    };
    f("node", &[], &[], &vec!["/api/v1/nodes".into()]);
    f("node", &vec!["foo".into(), "bar".into()], &[], &vec!["/api/v1/nodes".into()]);
    f(
        "node",
        &[],
        &vec![Selector { role: "pod".into(), label: "foo".into(), field: "bar".into(), ..Default::default() }],
        &vec!["/api/v1/nodes".into()],
    );
    f(
        "node",
        &[],
        &vec![Selector { role: "node".into(), label: "foo".into(), field: "bar".into(), ..Default::default() }],
        &vec!["/api/v1/nodes?labelSelector=foo&fieldSelector=bar".into()],
    );
    f(
        "node",
        &vec!["x".into(), "y".into()],
        &vec![Selector { role: "node".into(), label: "foo".into(), field: "bar".into(), ..Default::default() }],
        &vec!["/api/v1/nodes?labelSelector=foo&fieldSelector=bar".into()],
    );
    f("pod", &[], &[], &vec!["/api/v1/pods".into()]);
    f(
        "pod",
        &vec!["foo".into(), "bar".into()],
        &[],
        &vec!["/api/v1/namespaces/foo/pods".into(), "/api/v1/namespaces/bar/pods".into()],
    );
    f(
        "pod",
        &[],
        &vec![Selector { role: "node".into(), label: "foo".into(), ..Default::default() }],
        &vec!["/api/v1/pods".into()],
    );
    f(
        "pod",
        &[],
        &vec![
            Selector { role: "pod".into(), label: "foo".into(), ..Default::default() },
            Selector { role: "pod".into(), label: "x".into(), field: "y".into(), ..Default::default() },
        ],
        &vec!["/api/v1/pods?labelSelector=foo%2Cx&fieldSelector=y".into()],
    );
    f(
        "pod",
        &vec!["x".into(), "y".into()],
        &vec![
            Selector { role: "pod".into(), label: "foo".into(), ..Default::default() },
            Selector { role: "pod".into(), label: "x".into(), field: "y".into(), ..Default::default() },
        ],
        &vec![
            "/api/v1/namespaces/x/pods?labelSelector=foo%2Cx&fieldSelector=y".into(),
            "/api/v1/namespaces/y/pods?labelSelector=foo%2Cx&fieldSelector=y".into(),
        ],
    );
    f("service", &[], &[], &vec!["/api/v1/services".into()]);
    f(
        "service",
        &vec!["x".into(), "y".into()],
        &[],
        &vec!["/api/v1/namespaces/x/services".into(), "/api/v1/namespaces/y/services".into()],
    );
    f(
        "service",
        &[],
        &vec![
            Selector { role: "node".into(), label: "foo".into(), ..Default::default() },
            Selector { role: "service".into(), field: "bar".into(), ..Default::default() },
        ],
        &vec!["/api/v1/services?fieldSelector=bar".into()],
    );
    f(
        "service",
        &vec!["x".into(), "y".into()],
        &vec![Selector { role: "service".into(), label: "abc=de".into(), ..Default::default() }],
        &vec![
            "/api/v1/namespaces/x/services?labelSelector=abc%3Dde".into(),
            "/api/v1/namespaces/y/services?labelSelector=abc%3Dde".into(),
        ],
    );
    f("endpoints", &[], &[], &vec!["/api/v1/endpoints".into()]);
    f(
        "endpoints",
        &vec!["x".into(), "y".into()],
        &[],
        &vec!["/api/v1/namespaces/x/endpoints".into(), "/api/v1/namespaces/y/endpoints".into()],
    );
    f(
        "endpoints",
        &vec!["x".into(), "y".into()],
        &vec![
            Selector { role: "endpoints".into(), label: "bbb".into(), ..Default::default() },
            Selector { role: "node".into(), label: "aa".into(), ..Default::default() },
        ],
        &vec![
            "/api/v1/namespaces/x/endpoints?labelSelector=bbb".into(),
            "/api/v1/namespaces/y/endpoints?labelSelector=bbb".into(),
        ],
    );
    f("endpointslice", &[], &[], &vec!["/apis/discovery.k8s.io/v1/endpointslices".into()]);
    f(
        "endpointslice",
        &vec!["x".into(), "y".into()],
        &vec![Selector {
            role: "endpointslice".into(),
            field: "field".into(),
            label: "label".into(),
            ..Default::default()
        }],
        &vec![
            "/apis/discovery.k8s.io/v1/namespaces/x/endpointslices?labelSelector=label&fieldSelector=field".into(),
            "/apis/discovery.k8s.io/v1/namespaces/y/endpointslices?labelSelector=label&fieldSelector=field".into(),
        ],
    );
    f("ingress", &[], &[], &vec!["/apis/networking.k8s.io/v1/ingresses".into()]);
    f(
        "ingress",
        &vec!["x".into(), "y".into()],
        &vec![
            Selector { role: "node".into(), field: "xyay".into(), ..Default::default() },
            Selector { role: "ingress".into(), field: "abc".into(), ..Default::default() },
            Selector { role: "ingress".into(), label: "cde".into(), ..Default::default() },
            Selector { role: "ingress".into(), label: "baaa".into(), ..Default::default() },
        ],
        &vec![
            "/apis/networking.k8s.io/v1/namespaces/x/ingresses?labelSelector=cde%2Cbaaa&fieldSelector=abc".into(),
            "/apis/networking.k8s.io/v1/namespaces/y/ingresses?labelSelector=cde%2Cbaaa&fieldSelector=abc".into(),
        ],
    );
}

#[test]
fn parse_bookmark() {
    let data = r#"{"kind": "Pod", "apiVersion": "v1", "metadata": {"resourceVersion": "12746"} }"#;
    let bm = super::url_watcher::parse_bookmark(data.as_bytes()).unwrap();
    assert_eq!(bm.metadata.resource_version, "12746", "unexpected resourceVersion");
}

#[test]
fn get_scrape_work_objects() {
    run_case(
        Case {
            name: "simple 1 pod with update 1",
            expected_targets_len: 2,
            init: &[(
                "pod",
                r#"{
  "kind": "PodList",
  "apiVersion": "v1",
  "metadata": {
    "resourceVersion": "72425"
  },
  "items": [
{
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": {
        "labels": {
            "app.kubernetes.io/instance": "stack",
            "pod-template-hash": "5b9c6cf775"
        },
        "name": "stack-name-1",
        "namespace": "default"
    },
    "spec": {
        "containers": [
            {
               "name": "generic-pod"
            }
        ]
    },
    "status": {
        "podIP": "10.10.2.2",
        "phase": "Running"
    }
}]}"#,
            )],
            watch: &[(
                "pod",
                &[r#"{
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": {
        "labels": {
            "app.kubernetes.io/instance": "stack",
            "pod-template-hash": "5b9c6cf775"
        },
        "name": "stack-next-2",
        "namespace": "default"
    },
    "spec": {
        "containers": [
            {
               "name": "generic-pod-2"
            }
        ]
    },
    "status": {
        "podIP": "10.10.2.5",
        "phase": "Running"
    }
}"#],
            )],
        },
        SdConfig { role: "pod".into(), ..Default::default() },
    );
    run_case(
        Case {
            name: "endpoints with service update",
            expected_targets_len: 2,
            init: &[
                (
                    "service",
                    r#"{
  "kind": "ServiceList",
  "apiVersion": "v1",
  "metadata": {
    "resourceVersion": "72425"
  },
  "items": []}"#,
                ),
                (
                    "endpoints",
                    r#"{
  "kind": "EndpointsList",
  "apiVersion": "v1",
  "metadata": {
    "resourceVersion": "72425"
  },
  "items": [
{
    "apiVersion": "v1",
    "kind": "Endpoints",
    "metadata": {
        "annotations": {
            "endpoints.kubernetes.io/last-change-trigger-time": "2021-04-27T02:06:55Z"
        },
        "labels": {
            "app.kubernetes.io/managed-by": "Helm"
        },
        "name": "stack-kube-state-metrics",
        "namespace": "default"
    },
    "subsets": [
        {
            "addresses": [
                {
                    "ip": "10.244.0.5",
                    "nodeName": "kind-control-plane",
                    "targetRef": {
                        "kind": "Pod",
                        "name": "stack-kube-state-metrics-db5879bf8-bg78p",
                        "namespace": "default"
                    }
                }
            ],
            "ports": [
                {
                    "name": "http",
                    "port": 8080,
                    "protocol": "TCP"
                }
            ]
        }
    ]
}
]}"#,
                ),
                (
                    "pod",
                    r#"{
  "kind": "PodList",
  "apiVersion": "v1",
  "metadata": {
    "resourceVersion": "72425"
  },
  "items": [
{
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": {
        "labels": {
            "app.kubernetes.io/instance": "stack"
        },
        "name": "stack-kube-state-metrics-db5879bf8-bg78p",
        "namespace": "default"
    },
    "spec": {
        "containers": [
            {
                "image": "k8s.gcr.io/kube-state-metrics/kube-state-metrics:v1.9.8",
                "name": "kube-state-metrics",
                "ports": [
                    {
                        "containerPort": 8080,
                        "protocol": "TCP"
                    }
                ]
            },
            {
                "image": "k8s.gcr.io/kube-state-metrics/kube-state-metrics:v1.9.8",
                "name": "kube-state-metrics-2",
                "ports": [
                    {
                        "containerPort": 8085,
                        "protocol": "TCP"
                    }
                ]
            }
        ]
    },
    "status": {
        "phase": "Running",
        "podIP": "10.244.0.5"
    }
}
]}"#,
                ),
            ],
            watch: &[(
                "service",
                &[r#"{
    "apiVersion": "v1",
    "kind": "Service",
    "metadata": {
        "annotations": {
            "meta.helm.sh/release-name": "stack"
        },
        "labels": {
            "app.kubernetes.io/managed-by": "Helm",
            "app.kubernetes.io/name": "kube-state-metrics"
        },
        "name": "stack-kube-state-metrics",
        "namespace": "default"
    },
    "spec": {
        "clusterIP": "10.97.109.249",
        "ports": [
            {
                "name": "http",
                "port": 8080,
                "protocol": "TCP",
                "targetPort": 8080
            }
        ],
        "selector": {
            "app.kubernetes.io/instance": "stack",
            "app.kubernetes.io/name": "kube-state-metrics"
        },
        "type": "ClusterIP"
    }
}"#],
            )],
        },
        SdConfig { role: "endpoints".into(), ..Default::default() },
    );
    run_case(
        Case {
            name: "get nodes",
            expected_targets_len: 2,
            init: &[(
                "node",
                r#"{
  "kind": "NodeList",
  "apiVersion": "v1",
  "metadata": {
    "selfLink": "/api/v1/nodes",
    "resourceVersion": "22627"
  },
  "items": [
{
  "apiVersion": "v1",
  "kind": "Node",
  "metadata": {
    "annotations": {
      "kubeadm.alpha.kubernetes.io/cri-socket": "/run/containerd/containerd.sock"
    },
    "labels": {
      "beta.kubernetes.io/arch": "amd64",
      "beta.kubernetes.io/os": "linux"
    },
    "name": "kind-control-plane-new"
  },
  "status": {
    "addresses": [
      {
        "address": "10.10.2.5",
        "type": "InternalIP"
      },
      {
        "address": "kind-control-plane",
        "type": "Hostname"
      }
    ]
  }
}
]}"#,
            )],
            watch: &[(
                "node",
                &[r#"{
  "apiVersion": "v1",
  "kind": "Node",
  "metadata": {
    "annotations": {
      "kubeadm.alpha.kubernetes.io/cri-socket": "/run/containerd/containerd.sock"
    },
    "labels": {
      "beta.kubernetes.io/arch": "amd64",
      "beta.kubernetes.io/os": "linux"
    },
    "name": "kind-control-plane"
  },
  "status": {
    "addresses": [
      {
        "address": "10.10.2.2",
        "type": "InternalIP"
      },
      {
        "address": "kind-control-plane",
        "type": "Hostname"
      }
    ]
  }
}"#],
            )],
        },
        SdConfig { role: "node".into(), ..Default::default() },
    );
    run_case(
        Case {
            name: "2 service with 2 added",
            expected_targets_len: 4,
            init: &[(
                "service",
                r#"{
  "kind": "ServiceList",
  "apiVersion": "v1",
  "metadata": {
    "selfLink": "/api/v1/services",
    "resourceVersion": "60485"
  },
  "items": [
    {
      "metadata": {
        "name": "kube-dns",
        "namespace": "kube-system",
        "labels": {
          "k8s-app": "kube-dns"
        }
      },
      "spec": {
        "ports": [
          {
            "name": "dns",
            "protocol": "UDP",
            "port": 53,
            "targetPort": 53
          },
          {
            "name": "dns-tcp",
            "protocol": "TCP",
            "port": 53,
            "targetPort": 53
          }
        ],
        "selector": {
          "k8s-app": "kube-dns"
        },
        "clusterIP": "10.96.0.10",
        "type": "ClusterIP",
        "sessionAffinity": "None"
      }
    }
  ]
}"#,
            )],
            watch: &[(
                "service",
                &[
                    r#"{
  "metadata": {
    "name": "another-service-1",
    "namespace": "default",
    "labels": {
      "k8s-app": "kube-dns"
    }
  },
  "spec": {
    "ports": [
      {
        "name": "some-app-1-tcp",
        "protocol": "TCP",
        "port": 1053,
        "targetPort": 1053
      }
    ],
    "selector": {
      "k8s-app": "some-app-1"
    },
    "clusterIP": "10.96.0.10",
    "type": "ClusterIP"
  }
}"#,
                    r#"{
  "metadata": {
    "name": "another-service-2",
    "namespace": "default",
    "labels": {
      "k8s-app": "kube-dns"
    }
  },
  "spec": {
    "ports": [
      {
        "name": "some-app-2-tcp",
        "protocol": "TCP",
        "port": 1053,
        "targetPort": 1053
      }
    ],
    "selector": {
      "k8s-app": "some-app-2"
    },
    "clusterIP": "10.96.0.15",
    "type": "ClusterIP"
  }
}"#,
                ],
            )],
        },
        SdConfig { role: "service".into(), ..Default::default() },
    );
    run_case(
        Case {
            name: "1 ingress with 2 add",
            expected_targets_len: 3,
            init: &[(
                "ingress",
                r#"{
  "kind": "IngressList",
  "apiVersion": "extensions/v1",
  "metadata": {
    "selfLink": "/apis/extensions/v1/ingresses",
    "resourceVersion": "351452"
  },
  "items": [
    {
      "metadata": {
        "name": "test-ingress",
        "namespace": "default"
      },
      "spec": {
        "backend": {
          "serviceName": "testsvc",
          "servicePort": 80
        },
        "rules": [
          {
            "host": "foobar"
          }
        ]
      },
      "status": {
        "loadBalancer": {
          "ingress": [
            {
              "ip": "172.17.0.2"
            }
          ]
        }
      }
    }
  ]
}"#,
            )],
            watch: &[(
                "ingress",
                &[
                    r#"{
  "metadata": {
    "name": "test-ingress-1",
    "namespace": "default"
  },
  "spec": {
    "backend": {
      "serviceName": "testsvc",
      "servicePort": 801
    },
    "rules": [
      {
        "host": "foobar"
      }
    ]
  },
  "status": {
    "loadBalancer": {
      "ingress": [
        {
          "ip": "172.17.0.3"
        }
      ]
    }
  }
}"#,
                    r#"{
  "metadata": {
    "name": "test-ingress-2",
    "namespace": "default"
  },
  "spec": {
    "backend": {
      "serviceName": "testsvc",
      "servicePort": 802
    },
    "rules": [
      {
        "host": "foobar"
      }
    ]
  },
  "status": {
    "loadBalancer": {
      "ingress": [
        {
          "ip": "172.17.0.3"
        }
      ]
    }
  }
}"#,
                ],
            )],
        },
        SdConfig { role: "ingress".into(), ..Default::default() },
    );
    run_case(
        Case {
            name: "7 endpointslices slice with 1 service update",
            expected_targets_len: 7,
            init: &[
                (
                    "endpointslice",
                    r#"{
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
        "labels": {
          "kubernetes.io/service-name": "kubernetes"
        }
      },
      "addressType": "IPv4",
      "endpoints": [
        {
          "addresses": [
            "172.18.0.2"
          ],
          "conditions": {
            "ready": true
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
        "name": "kube-dns",
        "namespace": "kube-system",
        "labels": {
          "kubernetes.io/service-name": "kube-dns"
        }
      },
      "addressType": "IPv4",
      "endpoints": [
        {
          "addresses": [
            "10.244.0.3"
          ],
          "conditions": {
            "ready": true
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
        },
        {
          "addresses": [
            "10.244.0.4"
          ],
          "conditions": {
            "ready": true
          },
          "targetRef": {
            "kind": "Pod",
            "namespace": "kube-system",
            "name": "coredns-66bff467f8-kpbhk",
            "uid": "db38d8b4-847a-4e82-874c-fe444fba2718",
            "resourceVersion": "576"
          },
          "topology": {
            "kubernetes.io/hostname": "kind-control-plane"
          }
        }
      ],
      "ports": [
        {
          "name": "dns-tcp",
          "protocol": "TCP",
          "port": 53
        },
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
}"#,
                ),
                (
                    "pod",
                    r#"{
  "kind": "PodList",
  "apiVersion": "v1",
  "metadata": {
    "resourceVersion": "72425"
  },
  "items": [
{
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": {
        "labels": {
            "app.kubernetes.io/instance": "stack",
            "pod-template-hash": "5b9c6cf775"
        },
        "name": "coredns-66bff467f8-kpbhk",
        "namespace": "kube-system"
    },
    "spec": {
        "containers": [
            {
               "name": "generic-pod"
            }
        ]
    },
    "status": {
        "podIP": "10.10.2.2",
        "phase": "Running"
    }
},
{
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": {
        "labels": {
            "app.kubernetes.io/instance": "stack",
            "pod-template-hash": "5b9c6cf775"
        },
        "name": "coredns-66bff467f8-z8czk",
        "namespace": "kube-system"
    },
    "spec": {
        "containers": [
            {
               "name": "generic-pod"
            }
        ]
    },
    "status": {
        "podIP": "10.10.2.3",
        "phase": "Running"
    }
}
]}"#,
                ),
                (
                    "service",
                    r#"{
  "kind": "ServiceList",
  "apiVersion": "v1",
  "metadata": {
    "selfLink": "/api/v1/services",
    "resourceVersion": "60485"
  },
  "items": [
    {
      "metadata": {
        "name": "kube-dns",
        "namespace": "kube-system",
        "labels": {
          "k8s-app": "kube-dns"
        }
      },
      "spec": {
        "ports": [
          {
            "name": "dns",
            "protocol": "UDP",
            "port": 53,
            "targetPort": 53
          },
          {
            "name": "dns-tcp",
            "protocol": "TCP",
            "port": 53,
            "targetPort": 53
          }
        ],
        "selector": {
          "k8s-app": "kube-dns"
        },
        "clusterIP": "10.96.0.10",
        "type": "ClusterIP",
        "sessionAffinity": "None"
      }
    }
  ]
}"#,
                ),
            ],
            watch: &[(
                "service",
                &[r#"    {
      "metadata": {
        "name": "kube-dns",
        "namespace": "kube-system",
        "labels": {
          "k8s-app": "kube-dns",
          "some-new": "label-value"
        }
      },
      "spec": {
        "ports": [
          {
            "name": "dns-tcp",
            "protocol": "TCP",
            "port": 53,
            "targetPort": 53
          }
        ],
        "selector": {
          "k8s-app": "kube-dns"
        },
        "clusterIP": "10.96.0.10",
        "type": "ClusterIP",
        "sessionAffinity": "None"
      }
    }
"#],
            )],
        },
        SdConfig { role: "endpointslice".into(), ..Default::default() },
    );
}

const LIST_PODS: &str = r#"{"metadata":{"resourceVersion":"1"},"items":[
    {"metadata":{"name":"a","namespace":"default"},"spec":{"containers":[{"name":"c"}]},"status":{"podIP":"10.0.0.1","phase":"Running"}}]}"#;

fn pod_config(url: &str) -> SdConfig {
    SdConfig { api_server: url.to_owned(), role: "pod".into(), ..SdConfig::default() }
}

#[test]
fn configs_share_one_watch_and_stop_promptly() {
    let srv = api_server(&[("pod", LIST_PODS)], &[]);
    let (a, b) = (pod_config(&srv.url), pod_config(&srv.url));
    a.must_start("", &swc_func());
    b.must_start("", &swc_func());
    let count = |c: &SdConfig| c.get_scrape_work_objects().unwrap().unwrap().len();
    assert_eq!((count(&a), count(&b)), (1, 1));
    wait_for("the watch", || srv.open_responses() == 1);
    let watches = |srv: &Server| srv.requests().iter().filter(|r| r.path.contains("watch=1")).count();
    assert_eq!(watches(&srv), 1, "the configs must share the watch");
    assert_eq!(srv.requests().len(), 2, "one list and one watch");

    // A reload stops the previous config and starts the new one, which reuses the watch.
    a.must_stop();
    let c = pod_config(&srv.url);
    c.must_start("", &swc_func());
    assert_eq!(count(&c), 1);
    assert_eq!(watches(&srv), 1);

    let gw = c.api_watcher().unwrap().unwrap().gw.clone();
    b.must_stop();
    c.must_stop();
    let start = std::time::Instant::now();
    gw.stop();
    assert!(start.elapsed() < std::time::Duration::from_millis(500), "stop must interrupt the watch");
    wait_for("the watch to close", || srv.open_responses() == 0);
}

#[test]
fn secrets_stay_out_of_errors_and_yaml() {
    let v = vm_http::promauth::yaml::parse(
        "role: pod\napi_server: http://u:SEKRET1@127.0.0.1:1\nkubeconfig_file: /nonexistent\nbearer_token: SEKRET2\n",
    )
    .unwrap();
    let sdc = SdConfig::from_yaml(&v).unwrap();
    sdc.must_start("", &swc_func());
    let err = format!("{:#}", sdc.get_scrape_work_objects().unwrap().err().unwrap());
    let yaml = crate::yamlconv::emit(&sdc.to_yaml());
    for s in [err, yaml] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}
