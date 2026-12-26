use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::consul::parse_agent;
use crate::discovery::testutil::{Server, labels, ok};
use crate::discoveryutil::test_equal_labelss;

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
    let agent = parse_agent(
        r#"
{
  "Member": {
    "Addr": "10.1.10.12"
  },
  "Config": {
    "Datacenter": "dc1",
    "NodeName": "foobar"
  },
  "Meta": {
    "instance_type": "t2.medium"
  }
}
"#
        .as_bytes(),
    )
    .unwrap();
    let got = [target_labels(&sns[0], "redis", ",", &agent)];
    test_equal_labelss(
        &got,
        &vec![labels(&[
            ("__address__", "10.1.10.12:8000"),
            ("__meta_consulagent_address", "10.1.10.12"),
            ("__meta_consulagent_dc", "dc1"),
            ("__meta_consulagent_health", "passing"),
            ("__meta_consulagent_metadata_instance_type", "t2.medium"),
            ("__meta_consulagent_namespace", "ns-dev"),
            ("__meta_consulagent_node", "foobar"),
            ("__meta_consulagent_service", "redis"),
            ("__meta_consulagent_service_address", "10.1.10.12"),
            ("__meta_consulagent_service_id", "redis"),
            ("__meta_consulagent_service_metadata_redis_version", "4.0"),
            ("__meta_consulagent_service_port", "8000"),
            ("__meta_consulagent_tagged_address_lan", "10.1.10.12:8000"),
            ("__meta_consulagent_tagged_address_wan", "198.18.1.2:80"),
            ("__meta_consulagent_tag_foo", "bar"),
            ("__meta_consulagent_tag_primary", ""),
            ("__meta_consulagent_tagpresent_foo", "true"),
            ("__meta_consulagent_tagpresent_primary", "true"),
            ("__meta_consulagent_tags", ",primary,foo=bar,"),
        ])],
    );
}

#[test]
fn discovers_the_services_of_the_agent() {
    let srv = Server::new(|req| {
        if req.path.starts_with("/v1/agent/self") {
            ok(r#"{"Config":{"Datacenter":"dc1"},"Member":{"Addr":"10.0.0.9"}}"#)
        } else if req.path.starts_with("/v1/agent/services") {
            ok(r#"{"web":{"Service":"web","Datacenter":"dc1"},"other":{"Service":"other","Datacenter":"dc2"}}"#)
        } else {
            ok(r#"[{"Service":{"ID":"web","Port":80}}]"#)
        }
    });
    let sdc = SdConfig { server: srv.host(), ..SdConfig::default() };
    let got = sdc.get_labels(".").unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].get("__address__"), b"10.0.0.9:80");
    let start = std::time::Instant::now();
    sdc.must_stop();
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}
