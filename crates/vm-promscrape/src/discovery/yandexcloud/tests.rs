#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::instance::*;
use super::*;
use crate::discovery::SdConfig as _;
use crate::discovery::testutil::{Server, labels, ok, status};
use crate::discoveryutil::test_equal_labelss;

#[test]
fn add_instance_labels() {
    let f = |instances: Vec<Instance>, want: Vec<Labels<'static>>| {
        test_equal_labelss(&super::instance::add_instance_labels(&instances), &want);
    };
    f(Default::default(), Default::default());
    let instances = vec![Instance {
        name: "server-1".into(),
        id: "test".into(),
        fqdn: "server-1.ru-central1.internal".into(),
        folder_id: "test".into(),
        status: "RUNNING".into(),
        platform_id: "s2.micro".into(),
        resources: Resources {
            cores: "2".into(),
            core_fraction: "20".into(),
            memory: "4".into(),
            ..Default::default()
        },
        network_interfaces: vec![NetworkInterface {
            index: "0".into(),
            primary_v4_address: PrimaryV4Address { address: "192.168.1.1".into(), ..Default::default() },
            ..Default::default()
        }],
        ..Default::default()
    }];
    let labelss_expected = vec![labels(&[
        ("__address__", "server-1.ru-central1.internal"),
        ("__meta_yandexcloud_instance_name", "server-1"),
        ("__meta_yandexcloud_instance_fqdn", "server-1.ru-central1.internal"),
        ("__meta_yandexcloud_instance_id", "test"),
        ("__meta_yandexcloud_instance_status", "RUNNING"),
        ("__meta_yandexcloud_instance_platform_id", "s2.micro"),
        ("__meta_yandexcloud_instance_resources_cores", "2"),
        ("__meta_yandexcloud_instance_resources_core_fraction", "20"),
        ("__meta_yandexcloud_instance_resources_memory", "4"),
        ("__meta_yandexcloud_folder_id", "test"),
        ("__meta_yandexcloud_instance_private_ip_0", "192.168.1.1"),
    ])];
    f(instances.clone(), labelss_expected.clone());
    let instances = vec![Instance {
        name: "server-1".into(),
        id: "test".into(),
        fqdn: "server-1.ru-central1.internal".into(),
        folder_id: "test".into(),
        status: "RUNNING".into(),
        platform_id: "s2.micro".into(),
        resources: Resources {
            cores: "2".into(),
            core_fraction: "20".into(),
            memory: "4".into(),
            ..Default::default()
        },
        network_interfaces: vec![NetworkInterface {
            index: "0".into(),
            primary_v4_address: PrimaryV4Address {
                address: "192.168.1.1".into(),
                one_to_one_nat: OneToOneNat { address: "1.1.1.1".into(), ..Default::default() },
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    }];
    let labelss_expected = vec![labels(&[
        ("__address__", "server-1.ru-central1.internal"),
        ("__meta_yandexcloud_instance_fqdn", "server-1.ru-central1.internal"),
        ("__meta_yandexcloud_instance_name", "server-1"),
        ("__meta_yandexcloud_instance_id", "test"),
        ("__meta_yandexcloud_instance_status", "RUNNING"),
        ("__meta_yandexcloud_instance_platform_id", "s2.micro"),
        ("__meta_yandexcloud_instance_resources_cores", "2"),
        ("__meta_yandexcloud_instance_resources_core_fraction", "20"),
        ("__meta_yandexcloud_instance_resources_memory", "4"),
        ("__meta_yandexcloud_folder_id", "test"),
        ("__meta_yandexcloud_instance_private_ip_0", "192.168.1.1"),
        ("__meta_yandexcloud_instance_public_ip_0", "1.1.1.1"),
    ])];
    f(instances.clone(), labelss_expected.clone());
    let instances = vec![Instance {
        name: "server-1".into(),
        id: "test".into(),
        fqdn: "server-1.ru-central1.internal".into(),
        folder_id: "test".into(),
        status: "RUNNING".into(),
        platform_id: "s2.micro".into(),
        resources: Resources {
            cores: "2".into(),
            core_fraction: "20".into(),
            memory: "4".into(),
            ..Default::default()
        },
        network_interfaces: vec![NetworkInterface {
            index: "0".into(),
            primary_v4_address: PrimaryV4Address {
                address: "192.168.1.1".into(),
                one_to_one_nat: OneToOneNat {
                    address: "1.1.1.1".into(),
                    dns_records: vec![DnsRecord { fqdn: "server-1.example.com".into(), ..Default::default() }],
                    ..Default::default()
                },
                dns_records: vec![DnsRecord { fqdn: "server-1.example.local".into(), ..Default::default() }],
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    }];
    let labelss_expected = vec![labels(&[
        ("__address__", "server-1.ru-central1.internal"),
        ("__meta_yandexcloud_instance_name", "server-1"),
        ("__meta_yandexcloud_instance_fqdn", "server-1.ru-central1.internal"),
        ("__meta_yandexcloud_instance_id", "test"),
        ("__meta_yandexcloud_instance_status", "RUNNING"),
        ("__meta_yandexcloud_instance_platform_id", "s2.micro"),
        ("__meta_yandexcloud_instance_resources_cores", "2"),
        ("__meta_yandexcloud_instance_resources_core_fraction", "20"),
        ("__meta_yandexcloud_instance_resources_memory", "4"),
        ("__meta_yandexcloud_folder_id", "test"),
        ("__meta_yandexcloud_instance_private_ip_0", "192.168.1.1"),
        ("__meta_yandexcloud_instance_public_ip_0", "1.1.1.1"),
        ("__meta_yandexcloud_instance_private_dns_0", "server-1.example.local"),
        ("__meta_yandexcloud_instance_public_dns_0", "server-1.example.com"),
    ])];
    f(instances.clone(), labelss_expected.clone());
}

/// Answers the endpoints list and, depending on `token_status`, the metadata service.
fn cloud(token_status: u16) -> Server {
    Server::new(move |req| {
        let host = req.header("host").to_owned();
        match req.path.split('?').next().unwrap_or("") {
            "/endpoints" => ok(format!(
                r#"{{"endpoints":[{{"id":"compute","address":"{host}"}},{{"id":"iam","address":"{host}"}}]}}"#
            )),
            "/computeMetadata/v1/instance/service-accounts/default/token" => {
                if token_status != 200 {
                    return status(token_status, "SEKRET-body");
                }
                ok(r#"{"access_token":"tkn","expires_in":3600,"token_type":"Bearer"}"#)
            }
            "/iam/v1/tokens" => status(401, "SEKRET-body"),
            "/compute/v1/instances" if req.header("authorization") == "Bearer tkn" => {
                if req.path.contains("pageToken") {
                    ok(r#"{"instances":[{"fqdn":"b"}]}"#)
                } else {
                    ok(r#"{"instances":[{"fqdn":"a"}],"nextPageToken":"p"}"#)
                }
            }
            _ => status(404, "not found"),
        }
    })
}

fn config(srv: &Server) -> SdConfig {
    SdConfig {
        service: "compute".into(),
        api_endpoint: srv.url.clone(),
        folder_ids: vec!["f".into()],
        ..SdConfig::default()
    }
}

#[test]
fn discovers_with_the_instance_credentials() {
    let srv = cloud(200);
    let mut api = config(&srv).new_api(".").unwrap();
    api.metadata_url = srv.url.clone();
    assert_eq!(get_instances_labels(&api).unwrap().len(), 2);
}

#[test]
fn secrets_stay_out_of_errors_and_yaml() {
    let srv = cloud(500);
    let mut api = config(&srv).new_api(".").unwrap();
    api.metadata_url = srv.url.clone();
    let instance_error = format!("{:#}", get_instances_labels(&api).unwrap_err());
    let mut sdc = config(&srv);
    sdc.yandex_passport_oauth_token = Some(Secret("SEKRET-token".into()));
    let token_error = format!("{:#}", sdc.get_labels(".").unwrap_err());
    let yaml = crate::yamlconv::emit(&sdc.to_yaml());
    sdc.must_stop();
    for s in [instance_error, token_error, yaml] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}
