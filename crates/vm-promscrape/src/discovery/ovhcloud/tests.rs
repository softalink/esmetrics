use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::testutil::{Server, ok, status};

fn config(endpoint: &str, service: &str) -> SdConfig {
    SdConfig {
        endpoint: endpoint.into(),
        application_key: "no-op".into(),
        application_secret: Some(Secret("no-op".into())),
        consumer_key: Some(Secret("no-op".into())),
        service: service.into(),
        ..SdConfig::default()
    }
}

fn api_of(url: &str) -> ApiConfig {
    ApiConfig {
        client: HttpSettings::default().new_client(".", url).unwrap(),
        application_key: String::new(),
        application_secret: String::new(),
        consumer_key: String::new(),
        time_delta: Mutex::new(Some(1)),
    }
}

fn mock_server(kind: &'static str, name: &'static str, detail: &'static str, ips: &'static str) -> Server {
    Server::new(move |req| match req.path.strip_prefix(kind) {
        Some("") => ok(format!("[\"{name}\"]")),
        Some(p) if p == format!("/{name}") => ok(detail),
        Some(p) if p == format!("/{name}/ips") => ok(ips),
        _ => status(400, "invalid request"),
    })
}

fn labels_in_order(pairs: &[(&str, &str)]) -> Labels<'static> {
    let mut l = Labels::new(pairs.len());
    for (k, v) in pairs {
        l.add(k, v);
    }
    l
}

#[test]
fn new_api_config() {
    assert!(config("ovh-ca", "vps").new_api("").is_ok(), "normal case");
    assert!(config("in-correct-endpoint", "vps").new_api("").is_err(), "incorrect endpoint");
}

#[test]
fn get_labels() {
    let sdc = config("ovh-ca", "incorrect service");
    assert!(sdc.get_labels("").is_err(), "want error for an incorrect service");
    sdc.must_stop();
}

#[test]
fn get_dedicated_server_labels() {
    let srv = mock_server(
        "/dedicated/server",
        "ns0000000.ip-00-00-000.eu",
        r#"{
	"name": "ns0000000.ip-00-00-000.eu",
	"availabilityZone": "eu-west-gra-a",
	"datacenter": "gra2",
	"bootScript": null,
	"linkSpeed": 1000,
	"reverse": "ns0000000.ip-00-00-000.eu",
	"serverId": 1000000,
	"monitoring": false,
	"rootDevice": null,
	"noIntervention": false,
	"newUpgradeSystem": true,
	"rack": "G000A00",
	"rescueSshKey": null,
	"supportLevel": "pro",
	"powerState": "poweron",
	"commercialRange": "RISE-3",
	"professionalUse": false,
	"rescueMail": null,
	"region": "eu-west-gra",
	"bootId": 1,
	"state": "ok",
	"os": "centos7_64",
	"ip": "50.75.126.113",
	"iam": {
		"displayName": "ns0000000.ip-00-00-000.eu",
		"id": "000da00d-00d0-0b00-0000-00000a0000bd",
		"urn": "urn:v1:eu:resource:dedicatedServer:ns0000000.ip-00-00-000.eu"
	}
}"#,
        r#"["2001:40d0:302:8874::/64","50.75.126.113/32"]"#,
    );
    let want = labels_in_order(&[
        ("__address__", "50.75.126.113"),
        ("instance", "ns0000000.ip-00-00-000.eu"),
        ("__meta_ovhcloud_dedicated_server_state", "ok"),
        ("__meta_ovhcloud_dedicated_server_commercial_range", "RISE-3"),
        ("__meta_ovhcloud_dedicated_server_link_speed", "1000"),
        ("__meta_ovhcloud_dedicated_server_rack", "G000A00"),
        ("__meta_ovhcloud_dedicated_server_no_intervention", "false"),
        ("__meta_ovhcloud_dedicated_server_os", "centos7_64"),
        ("__meta_ovhcloud_dedicated_server_support_level", "pro"),
        ("__meta_ovhcloud_dedicated_server_server_id", "1000000"),
        ("__meta_ovhcloud_dedicated_server_reverse", "ns0000000.ip-00-00-000.eu"),
        ("__meta_ovhcloud_dedicated_server_datacenter", "gra2"),
        ("__meta_ovhcloud_dedicated_server_name", "ns0000000.ip-00-00-000.eu"),
        ("__meta_ovhcloud_dedicated_server_ipv4", "50.75.126.113"),
        ("__meta_ovhcloud_dedicated_server_ipv6", ""),
    ]);
    let got = dedicated_server::get_dedicated_server_labels(&api_of(&srv.url)).unwrap();
    assert_eq!(got, [want]);
}

#[test]
fn get_vps_labels() {
    let srv = mock_server(
        "/vps",
        "vps-000e0e00.vps.ovh.ca",
        r#"{
	"model": {
		"name": "vps-starter-1-2-20",
		"offer": "VPS vps2020-starter-1-2-20",
		"availableOptions": [],
		"maximumAdditionnalIp": 16,
		"version": "2019v1",
		"datacenter": [],
		"vcore": 1,
		"memory": 2048,
		"disk": 20
	},
	"netbootMode": "local",
	"cluster": "",
	"name": "vps-000e0e00.vps.ovh.ca",
	"displayName": "vps-000e0e00.vps.ovh.ca",
	"vcore": 1,
	"monitoringIpBlocks": [],
	"zone": "Region OpenStack: os-syd2",
	"memoryLimit": 2048,
	"offerType": "ssd",
	"state": "running",
	"keymap": null,
	"slaMonitoring": false,
	"iam": {
		"id": "00ea0000-0b0f-0000-0000-e000000a0000",
		"urn": "urn:v1:eu:resource:vps:vps-000e0e00.vps.ovh.ca"
	}
}"#,
        r#"["139.99.154.158","2402:1f00:8100:401::bb6"]"#,
    );
    let want = labels_in_order(&[
        ("__address__", "139.99.154.158"),
        ("instance", "vps-000e0e00.vps.ovh.ca"),
        ("__meta_ovhcloud_vps_offer", "VPS vps2020-starter-1-2-20"),
        ("__meta_ovhcloud_vps_datacenter", "[]"),
        ("__meta_ovhcloud_vps_model_vcore", "1"),
        ("__meta_ovhcloud_vps_maximum_additional_ip", "16"),
        ("__meta_ovhcloud_vps_version", "2019v1"),
        ("__meta_ovhcloud_vps_model_name", "vps-starter-1-2-20"),
        ("__meta_ovhcloud_vps_disk", "20"),
        ("__meta_ovhcloud_vps_memory", "2048"),
        ("__meta_ovhcloud_vps_zone", "Region OpenStack: os-syd2"),
        ("__meta_ovhcloud_vps_display_name", "vps-000e0e00.vps.ovh.ca"),
        ("__meta_ovhcloud_vps_cluster", ""),
        ("__meta_ovhcloud_vps_state", "running"),
        ("__meta_ovhcloud_vps_name", "vps-000e0e00.vps.ovh.ca"),
        ("__meta_ovhcloud_vps_netboot_mode", "local"),
        ("__meta_ovhcloud_vps_memory_limit", "2048"),
        ("__meta_ovhcloud_vps_offer_type", "ssd"),
        ("__meta_ovhcloud_vps_vcore", "1"),
        ("__meta_ovhcloud_vps_ipv4", "139.99.154.158"),
        ("__meta_ovhcloud_vps_ipv6", "2402:1f00:8100:401::bb6"),
    ]);
    let got = vps::get_vps_labels(&api_of(&srv.url)).unwrap();
    assert_eq!(got, [want]);
}

#[test]
fn requests_are_signed_and_secrets_stay_out() {
    let srv = Server::new(|req| if req.path == "/auth/time" { ok("1700000000") } else { status(403, "denied") });
    let mut api = api_of(&srv.url);
    api.application_secret = "SEKRET1".into();
    api.consumer_key = "consumer".into();
    api.time_delta = Mutex::new(None);
    let err = format!("{:#}", vps::get_vps_labels(&api).unwrap_err());
    let requests = srv.requests();
    assert_eq!(requests[1].header("x-ovh-consumer"), "consumer");
    assert_eq!(requests[1].header("x-ovh-signature").len(), 3 + 40);
    assert!(requests[1].header("x-ovh-timestamp").starts_with("170000000"));
    let mut sdc = config("ovh-ca", "vps");
    sdc.application_secret = Some(Secret("SEKRET2".into()));
    for s in [err, crate::yamlconv::emit(&sdc.to_yaml())] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}

#[test]
fn ip_parse_errors_do_not_quote_the_response() {
    for ips in [vec!["S3CRET_BODY"], vec![], vec!["S3CRET_BODY/32"], vec!["0.0.0.0"]] {
        let ips: Vec<String> = ips.into_iter().map(str::to_owned).collect();
        let err = super::common::parse_ip_list(&ips).unwrap_err().to_string();
        assert!(!err.contains("S3CRET_BODY") && !err.contains("0.0.0.0"), "{err}");
    }
}
