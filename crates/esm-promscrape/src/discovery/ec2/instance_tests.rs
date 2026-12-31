#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::HashMap;

use super::super::az::{
    AvailabilityZone, AvailabilityZoneInfo, AvailabilityZonesResponse, parse_availability_zones_response,
};
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn describe_availability_zones_response() {
    let data = r#"<DescribeAvailabilityZonesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
    <requestId>e23c5a54-a29c-43ee-8b55-0c13c26e9e01</requestId>
    <availabilityZoneInfo>
        <item>
            <optInStatus>opt-in-not-required</optInStatus>
            <zoneName>us-west-2a</zoneName>
            <zoneId>usw2-az1</zoneId>
            <zoneState>available</zoneState>
            <regionName>us-west-2</regionName>
            <messageSet/>
            <NetworkBorderGroup>us-west-2-lax-1</NetworkBorderGroup>
        </item>
        <item>
            <groupName>us-west-2</groupName>
            <optInStatus>opt-in-not-required</optInStatus>
            <zoneName>us-west-2b</zoneName>
            <zoneId>usw2-az2</zoneId>
            <zoneState>available</zoneState>
            <regionName>us-west-2</regionName>
            <messageSet/>
            <NetworkBorderGroup>us-west-2-lax-1</NetworkBorderGroup>
        </item>
    </availabilityZoneInfo>
</DescribeAvailabilityZonesResponse>
"#;
    let want = AvailabilityZonesResponse {
        availability_zone_info: AvailabilityZoneInfo {
            items: vec![
                AvailabilityZone { zone_name: "us-west-2a".into(), zone_id: "usw2-az1".into(), ..Default::default() },
                AvailabilityZone { zone_name: "us-west-2b".into(), zone_id: "usw2-az2".into(), ..Default::default() },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(parse_availability_zones_response(data.as_bytes()).unwrap(), want);
}

#[test]
fn parse_instances_response() {
    let data = r#"<?xml version="1.0" encoding="UTF-8"?>
<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2013-10-15/">
    <requestId>98667f8e-7fb6-441b-a612-41c6268c6399</requestId>
    <reservationSet>
        <item>
            <reservationId>r-05534f81f74ea7036</reservationId>
            <ownerId>793614593844</ownerId>
            <groupSet/>
            <instancesSet>
                <item>
                    <instanceId>i-0e730b692d9c15460</instanceId>
                    <imageId>ami-0eb89db7593b5d434</imageId>
                    <instanceState>
                        <code>16</code>
                        <name>running</name>
                    </instanceState>
                    <privateDnsName>ip-172-31-11-152.eu-west-2.compute.internal</privateDnsName>
                    <dnsName>ec2-3-8-232-141.eu-west-2.compute.amazonaws.com</dnsName>
                    <reason/>
                    <keyName>my-laptop</keyName>
                    <amiLaunchIndex>0</amiLaunchIndex>
                    <productCodes/>
                    <instanceType>t2.micro</instanceType>
                    <launchTime>2020-04-27T09:19:26.000Z</launchTime>
                    <placement>
                        <availabilityZone>eu-west-2c</availabilityZone>
                        <groupName/>
                        <tenancy>default</tenancy>
                    </placement>
                    <monitoring>
                        <state>disabled</state>
                    </monitoring>
                    <subnetId>subnet-57044c3e</subnetId>
                    <vpcId>vpc-f1eaad99</vpcId>
                    <privateIpAddress>172.31.11.152</privateIpAddress>
                    <ipAddress>3.8.232.141</ipAddress>
                    <sourceDestCheck>true</sourceDestCheck>
                    <groupSet>
                        <item>
                            <groupId>sg-05d74e4e8551bd020</groupId>
                            <groupName>launch-wizard-1</groupName>
                        </item>
                    </groupSet>
                    <architecture>x86_64</architecture>
                    <rootDeviceType>ebs</rootDeviceType>
                    <rootDeviceName>/dev/sda1</rootDeviceName>
                    <blockDeviceMapping>
                        <item>
                            <deviceName>/dev/sda1</deviceName>
                            <ebs>
                                <volumeId>vol-0153ef24058482522</volumeId>
                                <status>attached</status>
                                <attachTime>2020-04-27T09:19:27.000Z</attachTime>
                                <deleteOnTermination>true</deleteOnTermination>
                            </ebs>
                        </item>
                    </blockDeviceMapping>
                    <virtualizationType>hvm</virtualizationType>
                    <clientToken/>
                    <tagSet>
                        <item>
                            <key>foo</key>
                            <value>bar</value>
                        </item>
                    </tagSet>
                    <hypervisor>xen</hypervisor>
                    <networkInterfaceSet>
                        <item>
                            <networkInterfaceId>eni-01d7b338ea037a60b</networkInterfaceId>
                            <subnetId>subnet-57044c3e</subnetId>
                            <vpcId>vpc-f1eaad99</vpcId>
                            <description/>
                            <ownerId>793614593844</ownerId>
                            <status>in-use</status>
                            <macAddress>02:3b:63:46:13:9a</macAddress>
                            <privateIpAddress>172.31.11.152</privateIpAddress>
                            <privateDnsName>ip-172-31-11-152.eu-west-2.compute.internal</privateDnsName>
                            <sourceDestCheck>true</sourceDestCheck>
                            <groupSet>
                                <item>
                                    <groupId>sg-05d74e4e8551bd020</groupId>
                                    <groupName>launch-wizard-1</groupName>
                                </item>
                            </groupSet>
                            <attachment>
                                <attachmentId>eni-attach-030cc2cdffe745682</attachmentId>
                                <deviceIndex>0</deviceIndex>
                                <status>attached</status>
                                <attachTime>2020-04-27T09:19:26.000Z</attachTime>
                                <deleteOnTermination>true</deleteOnTermination>
                            </attachment>
                            <association>
                                <publicIp>3.8.232.141</publicIp>
                                <publicDnsName>ec2-3-8-232-141.eu-west-2.compute.amazonaws.com</publicDnsName>
                                <ipOwnerId>amazon</ipOwnerId>
                            </association>
                            <privateIpAddressesSet>
                                <item>
                                    <privateIpAddress>172.31.11.152</privateIpAddress>
                                    <privateDnsName>ip-172-31-11-152.eu-west-2.compute.internal</privateDnsName>
                                    <primary>true</primary>
                                    <association>
                                    <publicIp>3.8.232.141</publicIp>
                                    <publicDnsName>ec2-3-8-232-141.eu-west-2.compute.amazonaws.com</publicDnsName>
                                    <ipOwnerId>amazon</ipOwnerId>
                                    </association>
                                </item>
                            </privateIpAddressesSet>
							<ipv6AddressesSet>
								<item>
									<ipv6Address>2001:db8:cfc3:103c:fd0f:b3a5:cdd0:a4b2</ipv6Address>
									<isPrimaryIpv6>true</isPrimaryIpv6>
								</item>
								<item>
									<ipv6Address>2001:db8:6fd7:fc29:64a3:dbea:2232:abc7</ipv6Address>
									<isPrimaryIpv6>false</isPrimaryIpv6>
								</item>
							</ipv6AddressesSet>
                        </item>
                        <item>
                            <networkInterfaceId>eni-b6d6b8557400796ab</networkInterfaceId>
                            <subnetId>subnet-57044c3e</subnetId>
                            <vpcId>vpc-f1eaad99</vpcId>
                            <description/>
                            <ownerId>793614593844</ownerId>
                            <status>in-use</status>
                            <macAddress>e4:d7:52:da:44:16</macAddress>
                            <privateIpAddress/>
                            <groupSet>
                                <item>
                                    <groupId>sg-05d74e4e8551bd020</groupId>
                                    <groupName>launch-wizard-1</groupName>
                                </item>
                            </groupSet>
                            <attachment>
                                <attachmentId>eni-attach-36975bf35a621e5a0</attachmentId>
                                <deviceIndex>3</deviceIndex>
                                <status>attached</status>
                                <attachTime>2020-04-27T09:19:26.000Z</attachTime>
                                <deleteOnTermination>false</deleteOnTermination>
                                <networkCardIndex>0</networkCardIndex>
                            </attachment>
							<privateIpAddressesSet/>
							<ipv6AddressesSet>
								<item>
									<ipv6Address>2001:db8:b2eb:7c33:af23:6a89:312a:4694</ipv6Address>
									<isPrimaryIpv6>true</isPrimaryIpv6>
								</item>
								<item>
									<ipv6Address>2001:db8:3ab:1f77:f609:6ea:ecf0:86c1</ipv6Address>
									<isPrimaryIpv6>false</isPrimaryIpv6>
								</item>
							</ipv6AddressesSet>
                            <interfaceType>interface</interfaceType>
                            <operator>
                               <managed>false</managed>
                            </operator>
                        </item>
                    </networkInterfaceSet>
                    <ebsOptimized>false</ebsOptimized>
                    <instanceLifecycle>spot</instanceLifecycle>
                    <platform>windows</platform>
                    <ipv6Address>2001:db8:35e1:5a80:8dcb:7cda:a7e1:cbb7</ipv6Address>
                </item>
            </instancesSet>
        </item>
    </reservationSet>
</DescribeInstancesResponse>
"#;
    let ir = super::parse_instances_response(data.as_bytes()).unwrap();
    assert_eq!(
        ir,
        InstancesResponse {
            reservation_set: ReservationSet {
                items: vec![Reservation {
                    owner_id: "793614593844".into(),
                    instance_set: InstanceSet {
                        items: vec![Instance {
                            private_ip_address: "172.31.11.152".into(),
                            architecture: "x86_64".into(),
                            placement: Placement { availability_zone: "eu-west-2c".into(), ..Default::default() },
                            id: "i-0e730b692d9c15460".into(),
                            image_id: "ami-0eb89db7593b5d434".into(),
                            lifecycle: "spot".into(),
                            state: InstanceState { name: "running".into(), ..Default::default() },
                            r#type: "t2.micro".into(),
                            platform: "windows".into(),
                            subnet_id: "subnet-57044c3e".into(),
                            private_dns_name: "ip-172-31-11-152.eu-west-2.compute.internal".into(),
                            public_dns_name: "ec2-3-8-232-141.eu-west-2.compute.amazonaws.com".into(),
                            public_ip_address: "3.8.232.141".into(),
                            vpcid: "vpc-f1eaad99".into(),
                            network_interface_set: NetworkInterfaceSet {
                                items: vec![
                                    NetworkInterface {
                                        subnet_id: "subnet-57044c3e".into(),
                                        attachment: NetworkInterfaceAttachment {
                                            attachment_id: "eni-attach-030cc2cdffe745682".into(),
                                            device_index: 0,
                                            ..Default::default()
                                        },
                                        ipv6_addresses_set: Ipv6AddressesSet {
                                            items: vec![
                                                InstanceIpv6Address {
                                                    ipv6_address: "2001:db8:cfc3:103c:fd0f:b3a5:cdd0:a4b2".into(),
                                                    is_primary_ipv6: true,
                                                    ..Default::default()
                                                },
                                                InstanceIpv6Address {
                                                    ipv6_address: "2001:db8:6fd7:fc29:64a3:dbea:2232:abc7".into(),
                                                    is_primary_ipv6: false,
                                                    ..Default::default()
                                                }
                                            ],
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    },
                                    NetworkInterface {
                                        subnet_id: "subnet-57044c3e".into(),
                                        attachment: NetworkInterfaceAttachment {
                                            attachment_id: "eni-attach-36975bf35a621e5a0".into(),
                                            device_index: 3,
                                            ..Default::default()
                                        },
                                        ipv6_addresses_set: Ipv6AddressesSet {
                                            items: vec![
                                                InstanceIpv6Address {
                                                    ipv6_address: "2001:db8:b2eb:7c33:af23:6a89:312a:4694".into(),
                                                    is_primary_ipv6: true,
                                                    ..Default::default()
                                                },
                                                InstanceIpv6Address {
                                                    ipv6_address: "2001:db8:3ab:1f77:f609:6ea:ecf0:86c1".into(),
                                                    is_primary_ipv6: false,
                                                    ..Default::default()
                                                }
                                            ],
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }
                                ],
                                ..Default::default()
                            },
                            tag_set: TagSet {
                                items: vec![Tag { key: "foo".into(), value: "bar".into(), ..Default::default() }],
                                ..Default::default()
                            },
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        }
    );
    let rs = &ir.reservation_set.items[0];
    let az_map = HashMap::from([("eu-west-2c".to_owned(), "foobar-zone".to_owned())]);
    let mut got = Vec::new();
    rs.instance_set.items[0].append_target_labels(&mut got, &rs.owner_id, "region-a", 423, &az_map);
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "172.31.11.152:423"),
            ("__meta_ec2_architecture", "x86_64"),
            ("__meta_ec2_availability_zone", "eu-west-2c"),
            ("__meta_ec2_availability_zone_id", "foobar-zone"),
            ("__meta_ec2_default_ipv6_address", "2001:db8:cfc3:103c:fd0f:b3a5:cdd0:a4b2"),
            ("__meta_ec2_ami", "ami-0eb89db7593b5d434"),
            ("__meta_ec2_instance_id", "i-0e730b692d9c15460"),
            ("__meta_ec2_instance_lifecycle", "spot"),
            ("__meta_ec2_instance_state", "running"),
            ("__meta_ec2_instance_type", "t2.micro"),
            (
                "__meta_ec2_ipv6_addresses",
                ",2001:db8:cfc3:103c:fd0f:b3a5:cdd0:a4b2,2001:db8:6fd7:fc29:64a3:dbea:2232:abc7,2001:db8:b2eb:7c33:af23:6a89:312a:4694,2001:db8:3ab:1f77:f609:6ea:ecf0:86c1,",
            ),
            ("__meta_ec2_owner_id", "793614593844"),
            ("__meta_ec2_platform", "windows"),
            (
                "__meta_ec2_primary_ipv6_addresses",
                ",2001:db8:cfc3:103c:fd0f:b3a5:cdd0:a4b2,,,2001:db8:b2eb:7c33:af23:6a89:312a:4694,",
            ),
            ("__meta_ec2_primary_subnet_id", "subnet-57044c3e"),
            ("__meta_ec2_private_dns_name", "ip-172-31-11-152.eu-west-2.compute.internal"),
            ("__meta_ec2_private_ip", "172.31.11.152"),
            ("__meta_ec2_public_dns_name", "ec2-3-8-232-141.eu-west-2.compute.amazonaws.com"),
            ("__meta_ec2_public_ip", "3.8.232.141"),
            ("__meta_ec2_region", "region-a"),
            ("__meta_ec2_subnet_id", ",subnet-57044c3e,"),
            ("__meta_ec2_tag_foo", "bar"),
            ("__meta_ec2_vpc_id", "vpc-f1eaad99"),
        ])],
    );
}

#[test]
fn parse_instances_response_ipv6_only() {
    let data = r#"<?xml version="1.0" encoding="UTF-8"?>
<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
    <reservationSet>
        <item>
            <ownerId>793614593844</ownerId>
            <instancesSet>
                <item>
                    <instanceId>i-0e730b692d9c15460</instanceId>
                    <instanceState>
                        <code>16</code>
                        <name>running</name>
                    </instanceState>
                    <placement>
                        <availabilityZone>eu-west-2c</availabilityZone>
                    </placement>
                    <subnetId>subnet-57044c3e</subnetId>
                    <vpcId>vpc-f1eaad99</vpcId>
                    <ipv6Address>2001:db8:1:2::10</ipv6Address>
                    <networkInterfaceSet>
                        <item>
                            <subnetId>subnet-57044c3e</subnetId>
                            <attachment>
                                <attachmentId>eni-attach-0a1b2c3d4e5f60718</attachmentId>
                                <deviceIndex>0</deviceIndex>
                            </attachment>
                            <ipv6AddressesSet>
                                <item>
                                    <ipv6Address>2001:db8:1:2::11</ipv6Address>
                                    <isPrimaryIpv6>false</isPrimaryIpv6>
                                </item>
                                <item>
                                    <ipv6Address>2001:db8:1:2::10</ipv6Address>
                                    <isPrimaryIpv6>true</isPrimaryIpv6>
                                </item>
                            </ipv6AddressesSet>
                        </item>
                    </networkInterfaceSet>
                </item>
            </instancesSet>
        </item>
    </reservationSet>
</DescribeInstancesResponse>
"#;
    let ir = super::parse_instances_response(data.as_bytes()).unwrap();
    let rs = &ir.reservation_set.items[0];
    let mut got = Vec::new();
    rs.instance_set.items[0].append_target_labels(&mut got, &rs.owner_id, "region-a", 9100, &HashMap::new());
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "[2001:db8:1:2::10]:9100"),
            ("__meta_ec2_ami", ""),
            ("__meta_ec2_architecture", ""),
            ("__meta_ec2_availability_zone", "eu-west-2c"),
            ("__meta_ec2_availability_zone_id", ""),
            ("__meta_ec2_default_ipv6_address", "2001:db8:1:2::10"),
            ("__meta_ec2_instance_id", "i-0e730b692d9c15460"),
            ("__meta_ec2_instance_lifecycle", ""),
            ("__meta_ec2_instance_state", "running"),
            ("__meta_ec2_instance_type", ""),
            ("__meta_ec2_ipv6_addresses", ",2001:db8:1:2::11,2001:db8:1:2::10,"),
            ("__meta_ec2_owner_id", "793614593844"),
            ("__meta_ec2_platform", ""),
            ("__meta_ec2_primary_ipv6_addresses", ",2001:db8:1:2::10,"),
            ("__meta_ec2_primary_subnet_id", "subnet-57044c3e"),
            ("__meta_ec2_private_dns_name", ""),
            ("__meta_ec2_private_ip", ""),
            ("__meta_ec2_public_dns_name", ""),
            ("__meta_ec2_public_ip", ""),
            ("__meta_ec2_region", "region-a"),
            ("__meta_ec2_subnet_id", ",subnet-57044c3e,"),
            ("__meta_ec2_vpc_id", "vpc-f1eaad99"),
        ])],
    );
}

#[test]
fn instance_get_ipv6_addresses() {
    let f = |nis: Vec<NetworkInterface>, default: &str, primary: &[&str], all: &[&str]| {
        let inst = Instance {
            vpcid: "vpc-1".into(),
            network_interface_set: NetworkInterfaceSet { items: nis },
            ..Instance::default()
        };
        let (got_default, got_primary, got_all) = inst.get_ipv6_addresses();
        assert_eq!(got_default, default);
        assert_eq!(got_primary, primary);
        assert_eq!(got_all, all);
    };
    let ni = |subnet_id: &str, device_index: i64, items: Vec<InstanceIpv6Address>| {
        let mut attachment = NetworkInterfaceAttachment::default();
        if device_index >= 0 {
            attachment = NetworkInterfaceAttachment { attachment_id: "some-id".into(), device_index };
        }
        NetworkInterface { subnet_id: subnet_id.into(), attachment, ipv6_addresses_set: Ipv6AddressesSet { items } }
    };
    let primary = |a: &str| InstanceIpv6Address { ipv6_address: a.into(), is_primary_ipv6: true };
    let secondary = |a: &str| InstanceIpv6Address { ipv6_address: a.into(), is_primary_ipv6: false };
    f(vec![], "", &[], &[]);
    f(vec![ni("subnet-1", 0, vec![])], "", &[], &[]);
    f(
        vec![ni("subnet-1", 0, vec![secondary("2001:db8::1"), secondary("2001:db8::2")])],
        "2001:db8::1",
        &[],
        &["2001:db8::1", "2001:db8::2"],
    );
    f(
        vec![ni("subnet-1", 0, vec![secondary("2001:db8::1"), primary("2001:db8::2")])],
        "2001:db8::2",
        &["2001:db8::2"],
        &["2001:db8::1", "2001:db8::2"],
    );
    f(
        vec![ni("subnet-1", 2, vec![primary("2001:db8::2")]), ni("subnet-1", 1, vec![primary("2001:db8::1")])],
        "2001:db8::1",
        &["", "2001:db8::1", "2001:db8::2"],
        &["2001:db8::2", "2001:db8::1"],
    );
    f(
        vec![ni("subnet-1", -1, vec![primary("2001:db8::1")]), ni("subnet-1", -1, vec![primary("2001:db8::2")])],
        "2001:db8::1",
        &[],
        &["2001:db8::1", "2001:db8::2"],
    );
    f(vec![ni("", 0, vec![primary("2001:db8::1")]), ni("subnet-1", 1, vec![primary("")])], "", &[], &[]);
}

#[test]
fn instance_append_target_labels_address() {
    let f = |inst: Instance, want: &str| {
        let mut got = Vec::new();
        inst.append_target_labels(&mut got, "owner-1", "region-a", 80, &HashMap::new());
        if want.is_empty() {
            assert!(got.is_empty(), "expected no targets; got {}", got.len());
            return;
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].get("__address__"), want.as_bytes(), "unexpected __address__");
    };
    let ipv6_ni = NetworkInterface {
        subnet_id: "subnet-1".into(),
        attachment: NetworkInterfaceAttachment {
            attachment_id: "eni-attach-1".into(),
            device_index: 0,
            ..Default::default()
        },
        ipv6_addresses_set: Ipv6AddressesSet {
            items: vec![InstanceIpv6Address {
                ipv6_address: "2001:db8::1".into(),
                is_primary_ipv6: true,
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    f(Instance { vpcid: "vpc-1".into(), ..Default::default() }, "");
    f(
        Instance {
            vpcid: "vpc-1".into(),
            network_interface_set: NetworkInterfaceSet { items: vec![ipv6_ni.clone()], ..Default::default() },
            ..Default::default()
        },
        "[2001:db8::1]:80",
    );
    f(
        Instance {
            private_ip_address: "10.0.0.1".into(),
            vpcid: "vpc-1".into(),
            network_interface_set: NetworkInterfaceSet { items: vec![ipv6_ni.clone()], ..Default::default() },
            ..Default::default()
        },
        "10.0.0.1:80",
    );
}

#[test]
fn errors_do_not_echo_the_response_body() {
    let index = "<r><reservationSet><item><instancesSet><item><networkInterfaceSet><item><attachment>\
                 <deviceIndex>S3CRET_BODY</deviceIndex></attachment></item></networkInterfaceSet></item>\
                 </instancesSet></item></reservationSet></r>";
    for body in ["<a>&S3CRET_BODY;</a>", "<a></S3CRET_BODY>", "S3CRET_BODY", index] {
        let size = format!("{} bytes", body.len());
        let zones = parse_availability_zones_response(body.as_bytes()).map(drop);
        let instances = super::parse_instances_response(body.as_bytes()).map(drop);
        for result in [instances, zones] {
            let Err(e) = result else { continue };
            let err = format!("{e:#}");
            assert!(!err.contains("S3CRET_BODY") && err.contains(&size), "{err}");
        }
        assert!(super::parse_instances_response(body.as_bytes()).is_err(), "{body}");
    }
}
