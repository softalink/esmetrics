#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn parse_hypervisor_detail_failure() {
    assert!(parse_hypervisor_detail(b"{ff}").is_err(), "expecting non-nil error");
}

#[test]
fn parse_hypervisor_detail_success() {
    let data = r#"{
    "hypervisors": [
        {
            "cpu_info": {
                "arch": "x86_64",
                "model": "Nehalem",
                "vendor": "Intel",
                "features": [
                    "pge",
                    "clflush"
                ],
                "topology": {
                    "cores": 1,
                    "threads": 1,
                    "sockets": 4
                }
            },
            "current_workload": 0,
            "status": "enabled",
            "state": "up",
            "disk_available_least": 0,
            "host_ip": "1.1.1.1",
            "free_disk_gb": 1028,
            "free_ram_mb": 7680,
            "hypervisor_hostname": "host1",
            "hypervisor_type": "fake",
            "hypervisor_version": 1000,
            "id": 2,
            "local_gb": 1028,
            "local_gb_used": 0,
            "memory_mb": 8192,
            "memory_mb_used": 512,
            "running_vms": 0,
            "service": {
                "host": "host1",
                "id": 6,
                "disabled_reason": null
            },
            "vcpus": 2,
            "vcpus_used": 0
        }
    ]}"#;
    let want = HypervisorDetail {
        hypervisors: vec![Hypervisor {
            host_ip: "1.1.1.1".into(),
            id: 2,
            hostname: "host1".into(),
            status: "enabled".into(),
            state: "up".into(),
            r#type: "fake".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(parse_hypervisor_detail(data.as_bytes()).unwrap(), want);
}

#[test]
fn add_hypervisor_labels() {
    let hvs = vec![Hypervisor {
        r#type: "fake".into(),
        id: 5,
        state: "enabled".into(),
        status: "up".into(),
        hostname: "fakehost".into(),
        host_ip: "1.2.2.2".into(),
        ..Default::default()
    }];
    let got = super::add_hypervisor_labels(&hvs, 9100);
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "1.2.2.2:9100"),
            ("__meta_openstack_hypervisor_host_ip", "1.2.2.2"),
            ("__meta_openstack_hypervisor_hostname", "fakehost"),
            ("__meta_openstack_hypervisor_id", "5"),
            ("__meta_openstack_hypervisor_state", "enabled"),
            ("__meta_openstack_hypervisor_status", "up"),
            ("__meta_openstack_hypervisor_type", "fake"),
        ])],
    );
}
