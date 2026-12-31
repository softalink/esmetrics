#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::testutil::{Server, labels, ok};
use crate::discoveryutil::test_equal_labelss;

fn client(url: &str) -> Client {
    HttpSettings::default().new_client(".", url).unwrap()
}

#[test]
fn new_api_config_failure() {
    assert!(SdConfig::default().new_api(".").is_err(), "expecting non-nil error");
}

#[test]
fn new_api_config_success() {
    let mut sdc = SdConfig { label: "prod".into(), hostname: "foo".into(), ..SdConfig::default() };
    sdc.settings.http.bearer_token = Some(esm_http::promauth::Secret("foobar".into()));
    let api = sdc.new_api(".").unwrap();
    assert_eq!(api.list_query_params, "hostname=foo&label=prod");
}

#[test]
fn get_instances_success() {
    let srv = Server::new(|_| {
        ok(r#"{
			"instances": [{
			"id": "fake-id-07f7-4b68-88ac-fake-id",
			"os": "Ubuntu 22.04 x64",
			"ram": 1024,
			"disk": 25,
			"main_ip": "64.176.84.27",
			"vcpu_count": 1,
			"region": "sgp",
			"plan": "vc2-1c-1gb",
			"date_created": "2024-04-05T05:41:28+00:00",
			"status": "active",
			"allowed_bandwidth": 1,
			"netmask_v4": "255.255.254.0",
			"gateway_v4": "64.176.63.2",
			"power_status": "running",
			"server_status": "installingbooting",
			"v6_network": "2002:18f0:4100:263a::",
			"v6_main_ip": "2002:18f0:4100:263a:5300:07ff:fdd7:691c",
			"v6_network_size": 64,
			"label": "vultr-sd",
			"internal_ip": "",
			"kvm": "https:\/\/my.vultr.com\/subs\/vps\/novnc\/api.php?data=secret_data_string",
			"hostname": "vultr-sd",
			"tag": "",
			"tags": [],
			"os_id": 1743,
			"app_id": 0,
			"image_id": "",
			"firewall_group_id": "",
			"features": ["ipv6"],
			"user_scheme": "root"
		}]
	}"#)
    });
    let instances = get_instances(&client(&srv.url), "").unwrap();
    assert_eq!(
        instances,
        vec![Instance {
            id: "fake-id-07f7-4b68-88ac-fake-id".into(),
            os: "Ubuntu 22.04 x64".into(),
            ram: 1024,
            disk: 25,
            main_ip: "64.176.84.27".into(),
            vcpu_count: 1,
            region: "sgp".into(),
            plan: "vc2-1c-1gb".into(),
            allowed_bandwidth: 1,
            server_status: "installingbooting".into(),
            v6_main_ip: "2002:18f0:4100:263a:5300:07ff:fdd7:691c".into(),
            label: "vultr-sd".into(),
            internal_ip: "".into(),
            hostname: "vultr-sd".into(),
            tags: vec![],
            os_id: 1743,
            features: vec!["ipv6".into()],
            ..Default::default()
        }]
    );
}

#[test]
fn get_instances_failure() {
    let srv = Server::new(|_| ok("some error"));
    assert!(get_instances(&client(&srv.url), "").is_err(), "unexpected nil error");
}

const PAGE0: &str = r#"{
	"instances": [{
		"id": "1-fake-id-07f7-4b68-88ac-fake-id",
		"os": "Ubuntu 22.04 x64",
		"ram": 1024,
		"disk": 25,
		"main_ip": "64.176.84.27",
		"vcpu_count": 1,
		"region": "sgp",
		"plan": "vc2-1c-1gb",
		"date_created": "2024-04-05T05:41:28+00:00",
		"status": "active",
		"allowed_bandwidth": 1,
		"netmask_v4": "255.255.254.0",
		"gateway_v4": "64.176.63.2",
		"power_status": "running",
		"server_status": "installingbooting",
		"v6_network": "2002:18f0:4100:263a::",
		"v6_main_ip": "2002:18f0:4100:263a:5300:07ff:fdd7:691c",
		"v6_network_size": 64,
		"label": "vultr-sd",
		"internal_ip": "",
		"kvm": "https:\/\/my.vultr.com\/subs\/vps\/novnc\/api.php?data=secret_data_string",
		"hostname": "vultr-sd",
		"tag": "",
		"tags": [],
		"os_id": 1743,
		"app_id": 0,
		"image_id": "",
		"firewall_group_id": "",
		"features": ["ipv6"],
		"user_scheme": "root"
	}],
	"meta": {
		"links": {
			"next": "fake-cursor-string"
		}
	}
}"#;
const PAGE1: &str = r#"{
	"instances": [{
		"id": "2-fake-id-07f7-4b68-88ac-fake-id",
		"os": "Ubuntu 22.04 x64",
		"ram": 1024,
		"disk": 25,
		"main_ip": "64.176.84.27",
		"vcpu_count": 1,
		"region": "sgp",
		"plan": "vc2-1c-1gb",
		"date_created": "2024-04-05T05:41:28+00:00",
		"status": "active",
		"allowed_bandwidth": 1,
		"netmask_v4": "255.255.254.0",
		"gateway_v4": "64.176.63.2",
		"power_status": "running",
		"server_status": "installingbooting",
		"v6_network": "2002:18f0:4100:263a::",
		"v6_main_ip": "2002:18f0:4100:263a:5300:07ff:fdd7:691c",
		"v6_network_size": 64,
		"label": "vultr-sd",
		"internal_ip": "",
		"kvm": "https:\/\/my.vultr.com\/subs\/vps\/novnc\/api.php?data=secret_data_string",
		"hostname": "vultr-sd",
		"tag": "",
		"tags": [],
		"os_id": 1743,
		"app_id": 0,
		"image_id": "",
		"firewall_group_id": "",
		"features": ["ipv6"],
		"user_scheme": "root"
	}],
	"meta": {
		"links": {
			"next": ""
		}
	}
}"#;

#[test]
fn get_instances_paging() {
    let srv = Server::new(|req| ok(if req.path.contains("cursor=fake-cursor-string") { PAGE1 } else { PAGE0 }));
    let instances = get_instances(&client(&srv.url), "").unwrap();
    assert_eq!(
        instances,
        vec![
            Instance {
                id: "1-fake-id-07f7-4b68-88ac-fake-id".into(),
                os: "Ubuntu 22.04 x64".into(),
                ram: 1024,
                disk: 25,
                main_ip: "64.176.84.27".into(),
                vcpu_count: 1,
                region: "sgp".into(),
                plan: "vc2-1c-1gb".into(),
                allowed_bandwidth: 1,
                server_status: "installingbooting".into(),
                v6_main_ip: "2002:18f0:4100:263a:5300:07ff:fdd7:691c".into(),
                label: "vultr-sd".into(),
                internal_ip: "".into(),
                hostname: "vultr-sd".into(),
                tags: vec![],
                os_id: 1743,
                features: vec!["ipv6".into()],
                ..Default::default()
            },
            Instance {
                id: "2-fake-id-07f7-4b68-88ac-fake-id".into(),
                os: "Ubuntu 22.04 x64".into(),
                ram: 1024,
                disk: 25,
                main_ip: "64.176.84.27".into(),
                vcpu_count: 1,
                region: "sgp".into(),
                plan: "vc2-1c-1gb".into(),
                allowed_bandwidth: 1,
                server_status: "installingbooting".into(),
                v6_main_ip: "2002:18f0:4100:263a:5300:07ff:fdd7:691c".into(),
                label: "vultr-sd".into(),
                internal_ip: "".into(),
                hostname: "vultr-sd".into(),
                tags: vec![],
                os_id: 1743,
                features: vec!["ipv6".into()],
                ..Default::default()
            }
        ]
    );
    assert_eq!(srv.requests().len(), 2);
}

#[test]
fn get_instance_labels() {
    let input = vec![
        Instance {
            id: "fake-id-07f7-4b68-88ac-fake-id".into(),
            os: "Ubuntu 22.04 x64".into(),
            ram: 1024,
            disk: 25,
            main_ip: "64.176.84.27".into(),
            vcpu_count: 1,
            region: "sgp".into(),
            plan: "vc2-1c-1gb".into(),
            allowed_bandwidth: 1,
            server_status: "installingbooting".into(),
            v6_main_ip: "2002:18f0:4100:263a:5300:07ff:fdd7:691c".into(),
            label: "vultr-sd".into(),
            internal_ip: "".into(),
            hostname: "vultr-sd".into(),
            tags: vec!["mock tags".into()],
            os_id: 1743,
            features: vec!["ipv6".into()],
            ..Default::default()
        },
        Instance {
            id: "fake-id-07f7-4b68-88ac-fake-id".into(),
            os: "Ubuntu 22.04 x64".into(),
            ram: 1024,
            disk: 25,
            main_ip: "64.176.84.27".into(),
            vcpu_count: 1,
            region: "sgp".into(),
            plan: "vc2-1c-1gb".into(),
            allowed_bandwidth: 1,
            server_status: "installingbooting".into(),
            v6_main_ip: "2002:18f0:4100:263a:5300:07ff:fdd7:691c".into(),
            label: "vultr-sd".into(),
            internal_ip: "".into(),
            hostname: "vultr-sd".into(),
            tags: vec!["mock tags".into()],
            os_id: 1743,
            features: vec!["ipv6".into()],
            ..Default::default()
        },
    ];
    let got = super::get_instance_labels(&input, 8080);
    test_equal_labelss(
        &got,
        &[
            labels(&[
                ("__address__", "64.176.84.27:8080"),
                ("__meta_vultr_instance_id", "fake-id-07f7-4b68-88ac-fake-id"),
                ("__meta_vultr_instance_label", "vultr-sd"),
                ("__meta_vultr_instance_os", "Ubuntu 22.04 x64"),
                ("__meta_vultr_instance_os_id", "1743"),
                ("__meta_vultr_instance_region", "sgp"),
                ("__meta_vultr_instance_plan", "vc2-1c-1gb"),
                ("__meta_vultr_instance_main_ip", "64.176.84.27"),
                ("__meta_vultr_instance_internal_ip", ""),
                ("__meta_vultr_instance_main_ipv6", "2002:18f0:4100:263a:5300:07ff:fdd7:691c"),
                ("__meta_vultr_instance_hostname", "vultr-sd"),
                ("__meta_vultr_instance_server_status", "installingbooting"),
                ("__meta_vultr_instance_vcpu_count", "1"),
                ("__meta_vultr_instance_ram_mb", "1024"),
                ("__meta_vultr_instance_allowed_bandwidth_gb", "1"),
                ("__meta_vultr_instance_disk_gb", "25"),
                ("__meta_vultr_instance_features", ",ipv6,"),
                ("__meta_vultr_instance_tags", ",mock tags,"),
            ]),
            labels(&[
                ("__address__", "64.176.84.27:8080"),
                ("__meta_vultr_instance_id", "fake-id-07f7-4b68-88ac-fake-id"),
                ("__meta_vultr_instance_label", "vultr-sd"),
                ("__meta_vultr_instance_os", "Ubuntu 22.04 x64"),
                ("__meta_vultr_instance_os_id", "1743"),
                ("__meta_vultr_instance_region", "sgp"),
                ("__meta_vultr_instance_plan", "vc2-1c-1gb"),
                ("__meta_vultr_instance_main_ip", "64.176.84.27"),
                ("__meta_vultr_instance_internal_ip", ""),
                ("__meta_vultr_instance_main_ipv6", "2002:18f0:4100:263a:5300:07ff:fdd7:691c"),
                ("__meta_vultr_instance_hostname", "vultr-sd"),
                ("__meta_vultr_instance_server_status", "installingbooting"),
                ("__meta_vultr_instance_vcpu_count", "1"),
                ("__meta_vultr_instance_ram_mb", "1024"),
                ("__meta_vultr_instance_allowed_bandwidth_gb", "1"),
                ("__meta_vultr_instance_disk_gb", "25"),
                ("__meta_vultr_instance_features", ",ipv6,"),
                ("__meta_vultr_instance_tags", ",mock tags,"),
            ]),
        ],
    );
}
