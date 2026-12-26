use std::collections::BTreeMap;

use super::agent::{AgentConfig, AgentMember};
use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::testutil::{Reply, Server, labels, status, wait_for};
use crate::discoveryutil::test_equal_labelss;

mod agent {
    use super::*;

    #[test]
    fn parse_agent_failure() {
        for s in ["", "[1,23]"] {
            assert!(parse_agent(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
        }
    }

    #[test]
    fn parse_agent_success() {
        let data = r#"
{
  "Config": {
    "Datacenter": "dc1",
    "NodeName": "foobar",
    "NodeID": "9d754d17-d864-b1d3-e758-f3fe25a9874f",
    "Server": true,
    "Revision": "deadbeef",
    "Version": "1.0.0"
  },
  "DebugConfig": {
  },
  "Coord": {
    "Adjustment": 0,
    "Error": 1.5,
    "Vec": [0,0,0,0,0,0,0,0]
  },
  "Member": {
    "Name": "foobar",
    "Addr": "10.1.10.12",
    "Port": 8301,
    "Tags": {
      "bootstrap": "1",
      "dc": "dc1",
      "id": "40e4a748-2192-161a-0510-9bf59fe950b5",
      "port": "8300",
      "role": "consul",
      "vsn": "1",
      "vsn_max": "1",
      "vsn_min": "1"
    },
    "Status": 1,
    "ProtocolMin": 1,
    "ProtocolMax": 2,
    "ProtocolCur": 2,
    "DelegateMin": 2,
    "DelegateMax": 4,
    "DelegateCur": 4
  },
  "Meta": {
    "instance_type": "i2.xlarge",
    "os_version": "ubuntu_16.04"
  }
}
"#;
        let want = Agent {
            config: AgentConfig { datacenter: "dc1".into(), node_name: "foobar".into() },
            member: AgentMember { addr: "10.1.10.12".into() },
            meta: BTreeMap::from([
                ("instance_type".to_owned(), "i2.xlarge".to_owned()),
                ("os_version".to_owned(), "ubuntu_16.04".to_owned()),
            ]),
        };
        assert_eq!(parse_agent(data.as_bytes()).unwrap(), want);
    }
}

#[test]
fn parse_service_nodes_failure() {
    for s in ["", "[1,23]", r#"{"items":[{"metadata":1}]}"#] {
        assert!(parse_service_nodes(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    }
}

#[test]
fn parse_service_nodes_success() {
    let data = r#"
[
  {
    "Node": {
      "ID": "40e4a748-2192-161a-0510-9bf59fe950b5",
      "Node": "foobar",
      "Address": "10.1.10.12",
      "Datacenter": "dc1",
      "TaggedAddresses": {
        "lan": "10.1.10.12",
        "wan": "10.1.10.12"
      },
      "Meta": {
        "instance_type": "t2.medium"
      }
    },
    "Service": {
      "ID": "redis",
      "Service": "redis",
      "Tags": ["primary","foo=bar"],
      "Address": "10.1.10.12",
      "TaggedAddresses": {
        "lan": {
          "address": "10.1.10.12",
          "port": 8000
        },
        "wan": {
          "address": "198.18.1.2",
          "port": 80
        }
      },
      "Meta": {
        "redis_version": "4.0"
      },
      "Port": 8000,
      "Weights": {
        "Passing": 10,
        "Warning": 1
      },
      "Namespace": "ns-dev",
      "Partition": "part-foobar"
    },
    "Checks": [
      {
        "Node": "foobar",
        "CheckID": "service:redis",
        "Name": "Service 'redis' check",
        "Status": "passing",
        "Notes": "",
        "Output": "",
        "ServiceID": "redis",
        "ServiceName": "redis",
        "ServiceTags": ["primary"],
        "Namespace": "default"
      },
      {
        "Node": "foobar",
        "CheckID": "serfHealth",
        "Name": "Serf Health Status",
        "Status": "passing",
        "Notes": "",
        "Output": "",
        "ServiceID": "",
        "ServiceName": "",
        "ServiceTags": [],
        "Namespace": "default"
      }
    ]
  }
]
"#;
    let sns = parse_service_nodes(data.as_bytes()).unwrap();
    assert_eq!(sns.len(), 1);
    let got = [sns[0].target_labels("redis", ",")];
    test_equal_labelss(
        &got,
        &vec![labels(&[
            ("__address__", "10.1.10.12:8000"),
            ("__meta_consul_address", "10.1.10.12"),
            ("__meta_consul_dc", "dc1"),
            ("__meta_consul_health", "passing"),
            ("__meta_consul_metadata_instance_type", "t2.medium"),
            ("__meta_consul_namespace", "ns-dev"),
            ("__meta_consul_node", "foobar"),
            ("__meta_consul_partition", "part-foobar"),
            ("__meta_consul_service", "redis"),
            ("__meta_consul_service_address", "10.1.10.12"),
            ("__meta_consul_service_id", "redis"),
            ("__meta_consul_service_metadata_redis_version", "4.0"),
            ("__meta_consul_service_port", "8000"),
            ("__meta_consul_tagged_address_lan", "10.1.10.12"),
            ("__meta_consul_tagged_address_wan", "10.1.10.12"),
            ("__meta_consul_tag_foo", "bar"),
            ("__meta_consul_tag_primary", ""),
            ("__meta_consul_tagpresent_foo", "true"),
            ("__meta_consul_tagpresent_primary", "true"),
            ("__meta_consul_tags", ",primary,foo=bar,"),
        ])],
    );
}

const NODES: &str = r#"[{"Node":{"Address":"10.0.0.1","Datacenter":"dc1"},"Service":{"ID":"redis","Port":6379}}]"#;

/// Answers the first query of each path and holds the later ones, like Consul does.
fn consul_server() -> Server {
    Server::new(|req| {
        let body = if req.path.starts_with("/v1/agent/self") {
            r#"{"Config":{"Datacenter":"dc1"}}"#
        } else if !req.path.contains("index=0&") {
            return Reply::Hang;
        } else if req.path.starts_with("/v1/catalog/services") {
            r#"{"redis":[]}"#
        } else {
            NODES
        };
        Reply::Full(200, vec![("X-Consul-Index".to_owned(), "7".to_owned())], body.to_owned())
    })
}

#[test]
fn stop_interrupts_the_blocking_queries() {
    let srv = consul_server();
    let sdc = SdConfig { server: srv.host(), ..SdConfig::default() };
    // Twice, like a config reload followed by the shutdown.
    for _ in 0..2 {
        let client = new_client(".", &sdc.server, "", &sdc.settings, None, "", &None).unwrap();
        let mut source = new_source(&sdc, client, "dc1", "");
        source.interval = Duration::from_millis(10);
        let watcher = Watcher::new(source);
        assert_eq!(watcher.snapshot()["redis"].len(), 1);
        wait_for("both blocking queries", || srv.open_responses() == 2);
        let start = std::time::Instant::now();
        watcher.stop();
        assert!(start.elapsed() < Duration::from_secs(2), "stop took {:?}", start.elapsed());
        wait_for("the connections to close", || srv.open_responses() == 0);
    }
    assert_eq!(sdc.get_labels(".").unwrap().len(), 1);
    sdc.must_stop();
}

#[test]
fn secrets_stay_out_of_errors_and_yaml() {
    let srv = Server::new(|_| status(403, "denied"));
    let v = vm_http::promauth::yaml::parse(&format!(
        "server: 'http://u:SEKRET1@{}'\ntoken: SEKRET2\nusername: u\npassword: SEKRET3\n",
        srv.host()
    ))
    .unwrap();
    let sdc = SdConfig::from_yaml(&v).unwrap();
    let err = format!("{:#}", sdc.get_labels(".").unwrap_err());
    let yaml = crate::yamlconv::emit(&sdc.to_yaml());
    sdc.must_stop();
    for s in [err, yaml] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}
