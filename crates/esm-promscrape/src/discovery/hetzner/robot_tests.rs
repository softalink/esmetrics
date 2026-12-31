#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn parse_robot_server_list_response() {
    let data = r#"[
		{
		  "server":{
			"server_ip":"123.123.123.123",
			"server_ipv6_net":"2a01:f48:111:4221::",
			"server_number":321,
			"server_name":"server1",
			"product":"DS 3000",
			"dc":"NBG1-DC1",
			"traffic":"5 TB",
			"status":"ready",
			"cancelled":false,
			"paid_until":"2010-09-02",
			"ip":[
			  "123.123.123.123"
			],
			"subnet":[
			  {
				"ip":"2a01:4f8:111:4221::",
				"mask":"64"
			  }
			]
		  }
		},
		{
		  "server":{
			"server_ip":"123.123.123.124",
			"server_ipv6_net":"2a01:f48:111:4221::",
			"server_number":421,
			"server_name":"server2",
			"product":"X5",
			"dc":"FSN1-DC10",
			"traffic":"2 TB",
			"status":"ready",
			"cancelled":false,
			"paid_until":"2010-06-11",
			"ip":[
			  "123.123.123.124"
			],
			"subnet":null
		  }
		}
	  ]
"#;
    let rsl = parse_robot_servers(data.as_bytes()).unwrap();
    assert_eq!(
        rsl,
        vec![
            RobotServer {
                server_ip: "123.123.123.123".into(),
                server_ipv6: "2a01:f48:111:4221::".into(),
                server_number: 321,
                server_name: "server1".into(),
                product: "DS 3000".into(),
                dc: "NBG1-DC1".into(),
                status: "ready".into(),
                canceled: false,
                subnet: vec![RobotSubnet { ip: "2a01:4f8:111:4221::".into(), mask: "64".into(), ..Default::default() }],
                ..Default::default()
            },
            RobotServer {
                server_ip: "123.123.123.124".into(),
                server_ipv6: "2a01:f48:111:4221::".into(),
                server_number: 421,
                server_name: "server2".into(),
                product: "X5".into(),
                dc: "FSN1-DC10".into(),
                status: "ready".into(),
                canceled: false,
                subnet: Default::default(),
                ..Default::default()
            }
        ]
    );
    let got = [robot_target_labels(&rsl[0], 123)];
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "123.123.123.123:123"),
            ("__meta_hetzner_role", "robot"),
            ("__meta_hetzner_server_id", "321"),
            ("__meta_hetzner_server_name", "server1"),
            ("__meta_hetzner_server_status", "ready"),
            ("__meta_hetzner_public_ipv4", "123.123.123.123"),
            ("__meta_hetzner_public_ipv6_network", "2a01:4f8:111:4221::/64"),
            ("__meta_hetzner_datacenter", "nbg1-dc1"),
            ("__meta_hetzner_robot_datacenter", "nbg1-dc1"),
            ("__meta_hetzner_robot_product", "DS 3000"),
            ("__meta_hetzner_robot_cancelled", "false"),
        ])],
    );
}
