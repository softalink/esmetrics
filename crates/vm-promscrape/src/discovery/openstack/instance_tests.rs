#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::BTreeMap;

use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn add_instance_labels() {
    let f = |servers: Vec<Server>, want: Vec<Labels<'static>>| {
        test_equal_labelss(&super::add_instance_labels(&servers, 9100), &want);
    };
    f(Default::default(), Default::default());
    let servers = vec![Server {
        id: "10".into(),
        status: "enabled".into(),
        name: "server-1".into(),
        host_id: "some-host-id".into(),
        tenant_id: "some-tenant-id".into(),
        user_id: "some-user-id".into(),
        flavor: ServerFlavor { id: "5".into(), ..Default::default() },
        addresses: BTreeMap::from([(
            "test".into(),
            vec![ServerAddress {
                address: "192.168.0.1".into(),
                version: 4,
                r#type: "fixed".into(),
                ..Default::default()
            }],
        )]),
        ..Default::default()
    }];
    let labelss_expected = vec![labels(&[
        ("__address__", "192.168.0.1:9100"),
        ("__meta_openstack_address_pool", "test"),
        ("__meta_openstack_instance_flavor", "5"),
        ("__meta_openstack_instance_id", "10"),
        ("__meta_openstack_instance_name", "server-1"),
        ("__meta_openstack_instance_status", "enabled"),
        ("__meta_openstack_private_ip", "192.168.0.1"),
        ("__meta_openstack_project_id", "some-tenant-id"),
        ("__meta_openstack_user_id", "some-user-id"),
    ])];
    f(servers.clone(), labelss_expected.clone());
    let servers = vec![Server {
        id: "10".into(),
        status: "enabled".into(),
        name: "server-2".into(),
        host_id: "some-host-id".into(),
        tenant_id: "some-tenant-id".into(),
        user_id: "some-user-id".into(),
        flavor: ServerFlavor { id: "5".into(), ..Default::default() },
        addresses: BTreeMap::from([
            (
                "test".into(),
                vec![
                    ServerAddress {
                        address: "192.168.0.1".into(),
                        version: 4,
                        r#type: "fixed".into(),
                        ..Default::default()
                    },
                    ServerAddress {
                        address: "1.5.5.5".into(),
                        version: 4,
                        r#type: "floating".into(),
                        ..Default::default()
                    },
                ],
            ),
            (
                "internal".into(),
                vec![ServerAddress {
                    address: "10.10.0.1".into(),
                    version: 4,
                    r#type: "fixed".into(),
                    ..Default::default()
                }],
            ),
        ]),
        ..Default::default()
    }];
    let labelss_expected = vec![
        labels(&[
            ("__address__", "10.10.0.1:9100"),
            ("__meta_openstack_address_pool", "internal"),
            ("__meta_openstack_instance_flavor", "5"),
            ("__meta_openstack_instance_id", "10"),
            ("__meta_openstack_instance_name", "server-2"),
            ("__meta_openstack_instance_status", "enabled"),
            ("__meta_openstack_private_ip", "10.10.0.1"),
            ("__meta_openstack_project_id", "some-tenant-id"),
            ("__meta_openstack_user_id", "some-user-id"),
        ]),
        labels(&[
            ("__address__", "192.168.0.1:9100"),
            ("__meta_openstack_address_pool", "test"),
            ("__meta_openstack_instance_flavor", "5"),
            ("__meta_openstack_instance_id", "10"),
            ("__meta_openstack_instance_name", "server-2"),
            ("__meta_openstack_instance_status", "enabled"),
            ("__meta_openstack_private_ip", "192.168.0.1"),
            ("__meta_openstack_public_ip", "1.5.5.5"),
            ("__meta_openstack_project_id", "some-tenant-id"),
            ("__meta_openstack_user_id", "some-user-id"),
        ]),
    ];
    f(servers.clone(), labelss_expected.clone());
}

#[test]
fn parse_servers_detail() {
    let data = r#"{
   "servers":[
      {
         "id":"c9f68076-01a3-489a-aebe-8b773c71e7f3",
         "name":"test10",
         "status":"ACTIVE",
         "tenant_id":"d34be4e44f9c444eab9a5ec7b953951f",
         "user_id":"e55737f142ac42f18093037760656bd7",
         "metadata":{
            
         },
         "hostId":"e26db8db23736877aa92ebbbe11743b2a2a3b107aada00a8a0cf474b",
         "image":{
            "id":"253f7a69-dc79-4fb2-86f8-9ec92c94107a",
            "links":[
               {
                  "rel":"bookmark",
                  "href":"http://10.20.20.1:8774/images/253f7a69-dc79-4fb2-86f8-9ec92c94107a"
               }
            ]
         },
         "flavor":{
            "id":"1"
         },
         "addresses":{
            "test":[
               {
                  "version":4,
                  "addr":"192.168.222.15",
                  "OS-EXT-IPS:type":"fixed",
                  "OS-EXT-IPS-MAC:mac_addr":"fa:16:3e:b0:40:af"
               },
               {
                  "version":4,
                  "addr":"10.20.20.69",
                  "OS-EXT-IPS:type":"floating",
                  "OS-EXT-IPS-MAC:mac_addr":"fa:16:3e:b0:40:af"
               }
            ]
         },
         "accessIPv4":"",
         "accessIPv6":"",
         "key_name":"microstack",
         "security_groups":[
            {
               "name":"default"
            }
         ]
      }
   ]
}"#;
    let want = ServersDetail {
        servers: vec![Server {
            flavor: ServerFlavor { id: "1".into(), ..Default::default() },
            id: "c9f68076-01a3-489a-aebe-8b773c71e7f3".into(),
            tenant_id: "d34be4e44f9c444eab9a5ec7b953951f".into(),
            user_id: "e55737f142ac42f18093037760656bd7".into(),
            name: "test10".into(),
            host_id: "e26db8db23736877aa92ebbbe11743b2a2a3b107aada00a8a0cf474b".into(),
            status: "ACTIVE".into(),
            metadata: Default::default(),
            addresses: BTreeMap::from([(
                "test".into(),
                vec![
                    ServerAddress {
                        address: "192.168.222.15".into(),
                        version: 4,
                        r#type: "fixed".into(),
                        ..Default::default()
                    },
                    ServerAddress {
                        address: "10.20.20.69".into(),
                        version: 4,
                        r#type: "floating".into(),
                        ..Default::default()
                    },
                ],
            )]),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(super::parse_servers_detail(data.as_bytes()).unwrap(), want);
}
