#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn parse_list_instances() {
    let data = r#"{
  "data": [
    {
      "id": 26838044,
      "label": "prometheus-linode-sd-exporter-1",
      "group": "",
      "status": "running",
      "type": "g6-standard-2",
      "ipv4": ["45.33.82.151", "96.126.108.16"],
      "ipv6": "2600:3c03::f03c:92ff:fe1a:1382/128",
      "image": "linode/arch",
      "region": "us-east",
      "specs": {"disk": 81920, "memory": 4096, "vcpus": 2, "gpus": 0, "transfer": 4000},
      "backups": {"enabled": false},
      "hypervisor": "kvm",
      "tags": ["monitoring"]
    }
  ],
  "page": 1,
  "pages": 1,
  "results": 1
}"#;
    let mut resp: ListResponse = from_json(data.as_bytes()).unwrap();
    assert_eq!((resp.page, resp.pages), (1, 1), "unexpected pagination");
    let instances: Vec<Instance> = from_value(&mut resp.data).unwrap();
    assert_eq!(instances.len(), 1);
    let inst = &instances[0];
    assert_eq!((inst.id, inst.label.as_str()), (26838044, "prometheus-linode-sd-exporter-1"));
    assert_eq!((inst.ipv4.len(), inst.ipv4[0].as_str()), (2, "45.33.82.151"));
    assert_eq!((inst.specs.disk, inst.specs.memory), (81920, 4096));
    assert!(!inst.backups.enabled, "expected backups disabled");
}

#[test]
fn parse_ip_addresses_null_rdns() {
    let data = r#"[
    {
      "address": "192.168.148.94",
      "public": false,
      "rdns": null
    },
    {
      "address": "66.228.47.103",
      "public": true,
      "rdns": "li328-103.members.linode.com"
    }
  ]"#;
    let ips: Vec<IpAddress> = from_json(data.as_bytes()).unwrap();
    assert_eq!(ips.len(), 2);
    assert_eq!(ips[0].rdns, "", "expected empty rdns for null");
    assert_eq!(ips[1].rdns, "li328-103.members.linode.com");
}

#[test]
fn parse_ipv6_ranges() {
    let data = r#"[
    {
      "range": "2600:3c03:e000:123::",
      "prefix": 64,
      "route_target": "2600:3c03::f03c:92ff:fe1a:fb4c"
    }
  ]"#;
    let ranges: Vec<Ipv6Range> = from_json(data.as_bytes()).unwrap();
    assert_eq!((ranges.len(), ranges[0].prefix), (1, 64));
    assert_eq!(ranges[0].route_target, "2600:3c03::f03c:92ff:fe1a:fb4c");
}

#[test]
fn add_instance_labels() {
    let instances = vec![
        Instance {
            id: 26838044,
            label: "prometheus-linode-sd-exporter-1".into(),
            status: "running".into(),
            r#type: "g6-standard-2".into(),
            image: "linode/arch".into(),
            region: "us-east".into(),
            hypervisor: "kvm".into(),
            ipv4: vec!["45.33.82.151".into(), "96.126.108.16".into(), "192.168.170.51".into(), "192.168.201.25".into()],
            ipv6: "2600:3c03::f03c:92ff:fe1a:1382/128".into(),
            tags: vec!["monitoring".into()],
            specs: Specs { disk: 81920, memory: 4096, vcpus: 2, gpus: 0, transfer: 4000, ..Default::default() },
            ..Default::default()
        },
        Instance {
            id: 26848419,
            label: "prometheus-linode-sd-exporter-2".into(),
            status: "running".into(),
            r#type: "g6-standard-2".into(),
            image: "linode/debian10".into(),
            region: "eu-west".into(),
            hypervisor: "kvm".into(),
            ipv4: vec!["139.162.196.43".into()],
            ipv6: "2a01:7e00::f03c:92ff:fe1a:9976/128".into(),
            tags: vec!["monitoring".into()],
            specs: Specs { disk: 81920, memory: 4096, vcpus: 2, gpus: 0, transfer: 4000, ..Default::default() },
            ..Default::default()
        },
        Instance {
            id: 26837938,
            label: "prometheus-linode-sd-exporter-3".into(),
            status: "running".into(),
            r#type: "g6-standard-1".into(),
            image: "linode/ubuntu20.04".into(),
            region: "ca-central".into(),
            hypervisor: "kvm".into(),
            ipv4: vec!["192.53.120.25".into()],
            ipv6: "2600:3c04::f03c:92ff:fe1a:fb68/128".into(),
            tags: vec!["monitoring".into()],
            specs: Specs { disk: 51200, memory: 2048, vcpus: 1, gpus: 0, transfer: 2000, ..Default::default() },
            ..Default::default()
        },
        Instance {
            id: 26837992,
            label: "prometheus-linode-sd-exporter-4".into(),
            status: "running".into(),
            r#type: "g6-nanode-1".into(),
            image: "linode/ubuntu20.04".into(),
            region: "us-east".into(),
            hypervisor: "kvm".into(),
            ipv4: vec!["66.228.47.103".into(), "172.104.18.104".into(), "192.168.148.94".into()],
            ipv6: "2600:3c03::f03c:92ff:fe1a:fb4c/128".into(),
            tags: vec!["monitoring".into()],
            specs: Specs { disk: 25600, memory: 1024, vcpus: 1, gpus: 0, transfer: 1000, ..Default::default() },
            ..Default::default()
        },
        Instance {
            id: 999,
            label: "no-ipv4".into(),
            status: "running".into(),
            r#type: "g6-nanode-1".into(),
            image: "linode/ubuntu20.04".into(),
            region: "us-east".into(),
            ipv4: Default::default(),
            ipv6: "2600:3c03::1/128".into(),
            ..Default::default()
        },
    ];
    let ips = vec![
        IpAddress {
            address: "192.53.120.25".into(),
            public: true,
            rdns: "li2216-25.members.linode.com".into(),
            ..Default::default()
        },
        IpAddress {
            address: "66.228.47.103".into(),
            public: true,
            rdns: "li328-103.members.linode.com".into(),
            ..Default::default()
        },
        IpAddress {
            address: "172.104.18.104".into(),
            public: true,
            rdns: "li1832-104.members.linode.com".into(),
            ..Default::default()
        },
        IpAddress { address: "192.168.148.94".into(), public: false, rdns: "".into(), ..Default::default() },
        IpAddress { address: "192.168.170.51".into(), public: false, rdns: "".into(), ..Default::default() },
        IpAddress {
            address: "96.126.108.16".into(),
            public: true,
            rdns: "li365-16.members.linode.com".into(),
            ..Default::default()
        },
        IpAddress {
            address: "45.33.82.151".into(),
            public: true,
            rdns: "li1028-151.members.linode.com".into(),
            ..Default::default()
        },
        IpAddress { address: "192.168.201.25".into(), public: false, rdns: "".into(), ..Default::default() },
        IpAddress {
            address: "139.162.196.43".into(),
            public: true,
            rdns: "li1359-43.members.linode.com".into(),
            ..Default::default()
        },
        IpAddress {
            address: "2600:3c03::f03c:92ff:fe1a:1382".into(),
            public: true,
            rdns: "".into(),
            ..Default::default()
        },
        IpAddress {
            address: "2a01:7e00::f03c:92ff:fe1a:9976".into(),
            public: true,
            rdns: "".into(),
            ..Default::default()
        },
        IpAddress {
            address: "2600:3c04::f03c:92ff:fe1a:fb68".into(),
            public: true,
            rdns: "".into(),
            ..Default::default()
        },
        IpAddress {
            address: "2600:3c03::f03c:92ff:fe1a:fb4c".into(),
            public: true,
            rdns: "".into(),
            ..Default::default()
        },
    ];
    let ranges = vec![
        Ipv6Range {
            range: "2600:3c03:e000:123::".into(),
            prefix: 64,
            route_target: "2600:3c03::f03c:92ff:fe1a:fb4c".into(),
            ..Default::default()
        },
        Ipv6Range {
            range: "2600:3c04:e001:456::".into(),
            prefix: 64,
            route_target: "2600:3c04::f03c:92ff:fe1a:fb68".into(),
            ..Default::default()
        },
    ];
    let got = super::add_instance_labels(&instances, &ips, &ranges, 80, ",");
    test_equal_labelss(
        &got,
        &[
            labels(&[
                ("__address__", "45.33.82.151:80"),
                ("__meta_linode_instance_id", "26838044"),
                ("__meta_linode_instance_label", "prometheus-linode-sd-exporter-1"),
                ("__meta_linode_image", "linode/arch"),
                ("__meta_linode_private_ipv4", "192.168.170.51"),
                ("__meta_linode_public_ipv4", "45.33.82.151"),
                ("__meta_linode_public_ipv6", "2600:3c03::f03c:92ff:fe1a:1382"),
                ("__meta_linode_private_ipv4_rdns", ""),
                ("__meta_linode_public_ipv4_rdns", "li1028-151.members.linode.com"),
                ("__meta_linode_public_ipv6_rdns", ""),
                ("__meta_linode_region", "us-east"),
                ("__meta_linode_type", "g6-standard-2"),
                ("__meta_linode_status", "running"),
                ("__meta_linode_tags", ",monitoring,"),
                ("__meta_linode_group", ""),
                ("__meta_linode_gpus", "0"),
                ("__meta_linode_hypervisor", "kvm"),
                ("__meta_linode_backups", "disabled"),
                ("__meta_linode_specs_disk_bytes", "85899345920"),
                ("__meta_linode_specs_memory_bytes", "4294967296"),
                ("__meta_linode_specs_vcpus", "2"),
                ("__meta_linode_specs_transfer_bytes", "4194304000"),
                ("__meta_linode_extra_ips", ",96.126.108.16,192.168.201.25,"),
            ]),
            labels(&[
                ("__address__", "139.162.196.43:80"),
                ("__meta_linode_instance_id", "26848419"),
                ("__meta_linode_instance_label", "prometheus-linode-sd-exporter-2"),
                ("__meta_linode_image", "linode/debian10"),
                ("__meta_linode_private_ipv4", ""),
                ("__meta_linode_public_ipv4", "139.162.196.43"),
                ("__meta_linode_public_ipv6", "2a01:7e00::f03c:92ff:fe1a:9976"),
                ("__meta_linode_private_ipv4_rdns", ""),
                ("__meta_linode_public_ipv4_rdns", "li1359-43.members.linode.com"),
                ("__meta_linode_public_ipv6_rdns", ""),
                ("__meta_linode_region", "eu-west"),
                ("__meta_linode_type", "g6-standard-2"),
                ("__meta_linode_status", "running"),
                ("__meta_linode_tags", ",monitoring,"),
                ("__meta_linode_group", ""),
                ("__meta_linode_gpus", "0"),
                ("__meta_linode_hypervisor", "kvm"),
                ("__meta_linode_backups", "disabled"),
                ("__meta_linode_specs_disk_bytes", "85899345920"),
                ("__meta_linode_specs_memory_bytes", "4294967296"),
                ("__meta_linode_specs_vcpus", "2"),
                ("__meta_linode_specs_transfer_bytes", "4194304000"),
            ]),
            labels(&[
                ("__address__", "192.53.120.25:80"),
                ("__meta_linode_instance_id", "26837938"),
                ("__meta_linode_instance_label", "prometheus-linode-sd-exporter-3"),
                ("__meta_linode_image", "linode/ubuntu20.04"),
                ("__meta_linode_private_ipv4", ""),
                ("__meta_linode_public_ipv4", "192.53.120.25"),
                ("__meta_linode_public_ipv6", "2600:3c04::f03c:92ff:fe1a:fb68"),
                ("__meta_linode_private_ipv4_rdns", ""),
                ("__meta_linode_public_ipv4_rdns", "li2216-25.members.linode.com"),
                ("__meta_linode_public_ipv6_rdns", ""),
                ("__meta_linode_region", "ca-central"),
                ("__meta_linode_type", "g6-standard-1"),
                ("__meta_linode_status", "running"),
                ("__meta_linode_tags", ",monitoring,"),
                ("__meta_linode_group", ""),
                ("__meta_linode_gpus", "0"),
                ("__meta_linode_hypervisor", "kvm"),
                ("__meta_linode_backups", "disabled"),
                ("__meta_linode_specs_disk_bytes", "53687091200"),
                ("__meta_linode_specs_memory_bytes", "2147483648"),
                ("__meta_linode_specs_vcpus", "1"),
                ("__meta_linode_specs_transfer_bytes", "2097152000"),
                ("__meta_linode_ipv6_ranges", ",2600:3c04:e001:456::/64,"),
            ]),
            labels(&[
                ("__address__", "66.228.47.103:80"),
                ("__meta_linode_instance_id", "26837992"),
                ("__meta_linode_instance_label", "prometheus-linode-sd-exporter-4"),
                ("__meta_linode_image", "linode/ubuntu20.04"),
                ("__meta_linode_private_ipv4", "192.168.148.94"),
                ("__meta_linode_public_ipv4", "66.228.47.103"),
                ("__meta_linode_public_ipv6", "2600:3c03::f03c:92ff:fe1a:fb4c"),
                ("__meta_linode_private_ipv4_rdns", ""),
                ("__meta_linode_public_ipv4_rdns", "li328-103.members.linode.com"),
                ("__meta_linode_public_ipv6_rdns", ""),
                ("__meta_linode_region", "us-east"),
                ("__meta_linode_type", "g6-nanode-1"),
                ("__meta_linode_status", "running"),
                ("__meta_linode_tags", ",monitoring,"),
                ("__meta_linode_group", ""),
                ("__meta_linode_gpus", "0"),
                ("__meta_linode_hypervisor", "kvm"),
                ("__meta_linode_backups", "disabled"),
                ("__meta_linode_specs_disk_bytes", "26843545600"),
                ("__meta_linode_specs_memory_bytes", "1073741824"),
                ("__meta_linode_specs_vcpus", "1"),
                ("__meta_linode_specs_transfer_bytes", "1048576000"),
                ("__meta_linode_extra_ips", ",172.104.18.104,"),
                ("__meta_linode_ipv6_ranges", ",2600:3c03:e000:123::/64,"),
            ]),
        ],
    );
}

#[test]
fn add_instance_labels_private_only_fallback() {
    let instances = vec![
        Instance {
            id: 2,
            label: "vpc-only".into(),
            status: "running".into(),
            r#type: "g6-nanode-1".into(),
            image: "linode/ubuntu".into(),
            region: "us-east".into(),
            hypervisor: "kvm".into(),
            ipv4: vec!["10.0.0.5".into()],
            specs: Specs { disk: 1, memory: 1, vcpus: 1, transfer: 1, ..Default::default() },
            ..Default::default()
        },
        Instance {
            id: 3,
            label: "orphan".into(),
            status: "running".into(),
            r#type: "g6-nanode-1".into(),
            image: "linode/ubuntu".into(),
            region: "us-east".into(),
            ipv4: vec!["10.0.0.99".into()],
            specs: Specs { disk: 1, memory: 1, vcpus: 1, transfer: 1, ..Default::default() },
            ..Default::default()
        },
    ];
    let ips = vec![IpAddress { address: "10.0.0.5".into(), public: false, rdns: "".into(), ..Default::default() }];
    let got = super::add_instance_labels(&instances, &ips, &[], 80, ",");
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "10.0.0.5:80"),
            ("__meta_linode_instance_id", "2"),
            ("__meta_linode_instance_label", "vpc-only"),
            ("__meta_linode_image", "linode/ubuntu"),
            ("__meta_linode_private_ipv4", "10.0.0.5"),
            ("__meta_linode_public_ipv4", ""),
            ("__meta_linode_public_ipv6", ""),
            ("__meta_linode_private_ipv4_rdns", ""),
            ("__meta_linode_public_ipv4_rdns", ""),
            ("__meta_linode_public_ipv6_rdns", ""),
            ("__meta_linode_region", "us-east"),
            ("__meta_linode_type", "g6-nanode-1"),
            ("__meta_linode_status", "running"),
            ("__meta_linode_group", ""),
            ("__meta_linode_gpus", "0"),
            ("__meta_linode_hypervisor", "kvm"),
            ("__meta_linode_backups", "disabled"),
            ("__meta_linode_specs_disk_bytes", "1048576"),
            ("__meta_linode_specs_memory_bytes", "1048576"),
            ("__meta_linode_specs_vcpus", "1"),
            ("__meta_linode_specs_transfer_bytes", "1048576"),
        ])],
    );
}

#[test]
fn add_instance_labels_custom_port_and_tag_separator() {
    let instances = vec![Instance {
        id: 1,
        label: "node".into(),
        status: "running".into(),
        r#type: "g6-nanode-1".into(),
        image: "linode/ubuntu".into(),
        region: "us-east".into(),
        hypervisor: "kvm".into(),
        ipv4: vec!["1.2.3.4".into()],
        tags: vec!["a".into(), "b".into()],
        specs: Specs { disk: 1, memory: 1, vcpus: 1, transfer: 1, ..Default::default() },
        ..Default::default()
    }];
    let ips =
        vec![IpAddress { address: "1.2.3.4".into(), public: true, rdns: "example.com".into(), ..Default::default() }];
    let got = super::add_instance_labels(&instances, &ips, &[], 9100, ";");
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "1.2.3.4:9100"),
            ("__meta_linode_instance_id", "1"),
            ("__meta_linode_instance_label", "node"),
            ("__meta_linode_image", "linode/ubuntu"),
            ("__meta_linode_private_ipv4", ""),
            ("__meta_linode_public_ipv4", "1.2.3.4"),
            ("__meta_linode_public_ipv6", ""),
            ("__meta_linode_private_ipv4_rdns", ""),
            ("__meta_linode_public_ipv4_rdns", "example.com"),
            ("__meta_linode_public_ipv6_rdns", ""),
            ("__meta_linode_region", "us-east"),
            ("__meta_linode_type", "g6-nanode-1"),
            ("__meta_linode_status", "running"),
            ("__meta_linode_tags", ";a;b;"),
            ("__meta_linode_group", ""),
            ("__meta_linode_gpus", "0"),
            ("__meta_linode_hypervisor", "kvm"),
            ("__meta_linode_backups", "disabled"),
            ("__meta_linode_specs_disk_bytes", "1048576"),
            ("__meta_linode_specs_memory_bytes", "1048576"),
            ("__meta_linode_specs_vcpus", "1"),
            ("__meta_linode_specs_transfer_bytes", "1048576"),
        ])],
    );
}
