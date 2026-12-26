#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use crate::discovery::testutil::labels;
use crate::discoveryutil::test_equal_labelss;

#[test]
fn parse_api_response() {
    let data = r#"
{
  "droplets": [
    {
      "id": 3164444,
      "name": "example.com",
      "memory": 1024,
      "vcpus": 1,
      "status": "active",
      "kernel": {
        "id": 2233,
        "name": "Ubuntu 14.04 x64 vmlinuz-3.13.0-37-generic",
        "version": "3.13.0-37-generic"
      },
      "features": [
        "backups",
        "ipv6",
        "virtio"
      ],
      "snapshot_ids": [],
      "image": {
        "id": 6918990,
        "name": "14.04 x64",
        "distribution": "Ubuntu",
        "slug": "ubuntu-16-04-x64",
        "public": true,
        "regions": [
          "nyc1"
        ]
      },
      "size_slug": "s-1vcpu-1gb",
      "networks": {
        "v4": [
          {
            "ip_address": "104.236.32.182",
            "netmask": "255.255.192.0",
            "gateway": "104.236.0.1",
            "type": "public"
          }
        ],
        "v6": [
          {
            "ip_address": "2604:A880:0800:0010:0000:0000:02DD:4001",
            "netmask": 64,
            "gateway": "2604:A880:0800:0010:0000:0000:0000:0001",
            "type": "public"
          }
        ]
      },
      "region": {
        "name": "New York 3",
        "slug": "nyc3",
        "features": [
          "private_networking",
          "backups",
          "ipv6"
        ]
      },
      "tags": [
        "tag1",
        "tag2"
      ],
      "vpc_uuid": "f9b0769c-e118-42fb-a0c4-fed15ef69662"
    }
  ],
  "links": {
    "pages": {
      "last": "https://api.digitalocean.com/v2/droplets?page=3&per_page=1",
      "next": "https://api.digitalocean.com/v2/droplets?page=2&per_page=1"
    }
  }
}"#;
    let want = ListDropletResponse {
        droplets: vec![Droplet {
            image: DropletImage { name: "14.04 x64".into(), slug: "ubuntu-16-04-x64".into(), ..Default::default() },
            region: DropletRegion { slug: "nyc3".into(), ..Default::default() },
            networks: Networks {
                v6: vec![Network {
                    ip_address: "2604:A880:0800:0010:0000:0000:02DD:4001".into(),
                    r#type: "public".into(),
                    ..Default::default()
                }],
                v4: vec![Network {
                    ip_address: "104.236.32.182".into(),
                    r#type: "public".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            size_slug: "s-1vcpu-1gb".into(),
            features: vec!["backups".into(), "ipv6".into(), "virtio".into()],
            tags: vec!["tag1".into(), "tag2".into()],
            status: "active".into(),
            name: "example.com".into(),
            id: 3164444,
            vpc_uuid: "f9b0769c-e118-42fb-a0c4-fed15ef69662".into(),
            ..Default::default()
        }],
        links: Links {
            pages: LinksPages {
                last: "https://api.digitalocean.com/v2/droplets?page=3&per_page=1".into(),
                next: "https://api.digitalocean.com/v2/droplets?page=2&per_page=1".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(super::parse_api_response(data.as_bytes()).unwrap(), want);
}

#[test]
fn get_droplets() {
    let first = r#"{ "droplets": [
    {
      "id": 3164444,
      "name": "example.com",
      "status": "active",
      "image": {
        "id": 6918990,
        "name": "14.04 x64",
        "distribution": "Ubuntu",
        "slug": "ubuntu-16-04-x64",
        "public": true,
        "regions": [
          "nyc1"
        ]
      },
      "size_slug": "s-1vcpu-1gb",
      "networks": {
        "v4": [
          {
            "ip_address": "104.236.32.182",
            "netmask": "255.255.192.0",
            "gateway": "104.236.0.1",
            "type": "public"
          }
        ]
      },
      "region": {
        "name": "New York 3",
        "slug": "nyc3"
      },
      "tags": [
        "tag1",
        "tag2"
      ],
      "vpc_uuid": "f9b0769c-e118-42fb-a0c4-fed15ef69662"
    },
    {
      "id": 3164444,
      "name": "example.com",
      "status": "active",
      "image": {
        "id": 6918990,
        "name": "14.04 x64",
        "distribution": "Ubuntu",
        "slug": "ubuntu-16-04-x64"
      },
      "size_slug": "s-1vcpu-1gb",
      "networks": {
        "v4": [
          {
            "ip_address": "104.236.32.183",
            "netmask": "255.255.192.0",
            "gateway": "104.236.0.1",
            "type": "public"
          }
        ]
      },
      "region": {
        "name": "New York 3",
        "slug": "nyc3"
      },
      "vpc_uuid": "f9b0769c-e118-42fb-a0c4-fed15ef69662"
    },
    {
      "id": 3164444,
      "name": "example.com",
      "status": "active",
      "image": {
        "id": 6918990,
        "name": "14.04 x64",
        "distribution": "Ubuntu",
        "slug": "ubuntu-16-04-x64"
      },
      "size_slug": "s-1vcpu-1gb",
      "networks": {
        "v4": [
          {
            "ip_address": "104.236.32.183",
            "netmask": "255.255.192.0",
            "gateway": "104.236.0.1",
            "type": "public"
          }
        ]
      },
      "region": {
        "name": "New York 3",
        "slug": "nyc3"
      },
      "vpc_uuid": "f9b0769c-e118-42fb-a0c4-fed15ef69662"
    }
  ],
  "links": {
    "pages": {
      "last": "https://api.digitalocean.com/v2/droplets?page=3&per_page=1",
      "next": "https://api.digitalocean.com/v2/droplets?page=2&per_page=1"
    }
  }
}"#;
    let rest = r#"{ "droplets": [
    {
      "id": 3164444,
      "name": "example.com",
      "status": "active",
      "image": {
        "id": 6918990,
        "name": "14.04 x64",
        "distribution": "Ubuntu",
        "slug": "ubuntu-16-04-x64"
      },
      "size_slug": "s-1vcpu-1gb",
      "networks": {
        "v4": [
          {
            "ip_address": "104.236.32.183",
            "netmask": "255.255.192.0",
            "gateway": "104.236.0.1",
            "type": "public"
          }
        ]
      },
      "region": {
        "name": "New York 3",
        "slug": "nyc3"
      },
      "vpc_uuid": "f9b0769c-e118-42fb-a0c4-fed15ef69662"
    },
    {
      "id": 3164444,
      "name": "example.com",
      "status": "active",
      "image": {
        "id": 6918990,
        "name": "14.04 x64",
        "distribution": "Ubuntu",
        "slug": "ubuntu-16-04-x64"
      },
      "size_slug": "s-1vcpu-1gb",
      "networks": {
        "v4": [
          {
            "ip_address": "104.236.32.183",
            "netmask": "255.255.192.0",
            "gateway": "104.236.0.1",
            "type": "public"
          }
        ]
      },
      "region": {
        "name": "New York 3",
        "slug": "nyc3"
      },
      "vpc_uuid": "f9b0769c-e118-42fb-a0c4-fed15ef69662"
    }
  ]
}"#;
    let get = |path: &str| Ok(if path == DROPLETS_API_PATH { first } else { rest }.as_bytes().to_vec());
    let droplets = super::get_droplets(get).unwrap();
    assert_eq!(droplets.len(), 5, "unexpected droplets count: {droplets:?}");
}

#[test]
fn add_droplet_labels() {
    let droplets = vec![Droplet {
        id: 15,
        tags: vec!["private".into(), "test".into()],
        status: "active".into(),
        name: "ubuntu-1".into(),
        region: DropletRegion { slug: "do".into(), ..Default::default() },
        features: vec!["feature-1".into(), "feature-2".into()],
        size_slug: "base-1".into(),
        vpc_uuid: "vpc-1".into(),
        image: DropletImage { name: "ubuntu".into(), slug: "18".into(), ..Default::default() },
        networks: Networks {
            v4: vec![
                Network { r#type: "public".into(), ip_address: "100.100.100.100".into(), ..Default::default() },
                Network { r#type: "private".into(), ip_address: "10.10.10.10".into(), ..Default::default() },
            ],
            v6: vec![Network { r#type: "public".into(), ip_address: "::1".into(), ..Default::default() }],
            ..Default::default()
        },
        ..Default::default()
    }];
    let got = super::add_droplet_labels(&droplets, 9100);
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "100.100.100.100:9100"),
            ("__meta_digitalocean_droplet_id", "15"),
            ("__meta_digitalocean_droplet_name", "ubuntu-1"),
            ("__meta_digitalocean_features", ",feature-1,feature-2,"),
            ("__meta_digitalocean_image", "18"),
            ("__meta_digitalocean_image_name", "ubuntu"),
            ("__meta_digitalocean_private_ipv4", "10.10.10.10"),
            ("__meta_digitalocean_public_ipv4", "100.100.100.100"),
            ("__meta_digitalocean_public_ipv6", "::1"),
            ("__meta_digitalocean_region", "do"),
            ("__meta_digitalocean_size", "base-1"),
            ("__meta_digitalocean_status", "active"),
            ("__meta_digitalocean_tags", ",private,test,"),
            ("__meta_digitalocean_vpc", "vpc-1"),
        ])],
    );
}
