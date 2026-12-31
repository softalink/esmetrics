use super::auth::Endpoints;
use super::instance::parse_instance_list;
use super::*;
use crate::discovery::testutil::{Server, labels, ok, status};
use crate::discoveryutil::test_equal_labelss;

#[test]
fn marshalling_sd_config_with_zone_yaml() {
    let sdc = SdConfig {
        project: "test-project".into(),
        zone: vec!["zone-a".into(), "zone-b".into()],
        ..SdConfig::default()
    };
    let yaml = crate::yamlconv::emit(&crate::discovery::SdConfig::to_yaml(&sdc));
    assert_eq!(yaml, "project: test-project\nzone:\n- zone-a\n- zone-b\n");
}

#[test]
fn parse_instance_list_failure() {
    for s in ["", "[1,23]", r#"{"items":[{"metadata":1}]}"#] {
        assert!(parse_instance_list(s.as_bytes()).is_err(), "expecting non-nil error for {s:?}");
    }
}

#[test]
fn parse_instance_list_success() {
    let data = r#"
{
  "id": "projects/victoriametrics-test/zones/us-east1-b/instances",
  "items": [
    {
      "id": "7897352091592122",
      "creationTimestamp": "2020-02-16T07:10:14.357-08:00",
      "name": "play-1m-1-vmagent",
      "tags": {
        "items": [
          "play",
          "play-1m-1",
          "vmagent"
        ],
        "fingerprint": "O44NvJ36CCo="
      },
      "machineType": "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/zones/us-east1-b/machineTypes/f1-micro",
      "status": "RUNNING",
      "zone": "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/zones/us-east1-b",
      "networkInterfaces": [
        {
          "network": "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/global/networks/default",
          "subnetwork": "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/regions/us-east1/subnetworks/play-1m-1-snw",
          "networkIP": "10.11.2.7",
          "name": "nic0",
          "fingerprint": "O4eNOfaplJ4=",
          "kind": "compute#networkInterface"
        }
      ],
      "disks": [
        {
          "type": "PERSISTENT",
          "mode": "READ_WRITE",
          "source": "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/zones/us-east1-b/disks/play-1m-1-vmagent",
          "deviceName": "boot",
          "index": 0,
          "boot": true,
          "autoDelete": true,
          "licenses": [
            "https://www.googleapis.com/compute/v1/projects/cos-cloud-shielded/global/licenses/shielded-cos",
            "https://www.googleapis.com/compute/v1/projects/cos-cloud/global/licenses/cos",
            "https://www.googleapis.com/compute/v1/projects/cos-cloud/global/licenses/cos-pcid"
          ],
          "interface": "SCSI",
          "guestOsFeatures": [
            {
              "type": "VIRTIO_SCSI_MULTIQUEUE"
            },
            {
              "type": "UEFI_COMPATIBLE"
            }
          ],
          "diskSizeGb": "10",
          "kind": "compute#attachedDisk"
        }
      ],
      "metadata": {
        "fingerprint": "BAFZwTyaAxQ=",
        "items": [
          {
            "key": "gce-container-declaration",
            "value": "foobar"
	  }
        ],
        "kind": "compute#metadata"
      },
      "serviceAccounts": [
        {
          "email": "12-compute@developer.gserviceaccount.com",
          "scopes": [
            "https://www.googleapis.com/auth/devstorage.read_write",
            "https://www.googleapis.com/auth/logging.write",
            "https://www.googleapis.com/auth/monitoring.write",
            "https://www.googleapis.com/auth/servicecontrol",
            "https://www.googleapis.com/auth/service.management.readonly"
          ]
        }
      ],
      "selfLink": "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/zones/us-east1-b/instances/play-1m-1-vmagent",
      "scheduling": {
        "onHostMaintenance": "MIGRATE",
        "automaticRestart": true,
        "preemptible": false
      },
      "cpuPlatform": "Intel Haswell",
      "labels": {
        "goog-dm": "play-deployment",
        "cluster_num": "1",
        "cluster_retention": "1m",
        "env": "play",
        "type": "vmagent"
      },
      "labelFingerprint": "-CXeRXMQiVc=",
      "startRestricted": false,
      "deletionProtection": false,
      "shieldedInstanceConfig": {
        "enableSecureBoot": false,
        "enableVtpm": true,
        "enableIntegrityMonitoring": true
      },
      "shieldedInstanceIntegrityPolicy": {
        "updateAutoLearnPolicy": true
      },
      "fingerprint": "hd3NB2-9QIg=",
      "kind": "compute#instance"
    }
  ]
}
"#;
    let il = parse_instance_list(data.as_bytes()).unwrap();
    assert_eq!(il.items.len(), 1);
    let mut got = Vec::new();
    il.items[0].append_target_labels(&mut got, "proj-1", ",", 80);
    test_equal_labelss(
        &got,
        &[labels(&[
            ("__address__", "10.11.2.7:80"),
            ("__meta_gce_instance_id", "7897352091592122"),
            ("__meta_gce_instance_name", "play-1m-1-vmagent"),
            ("__meta_gce_instance_status", "RUNNING"),
            ("__meta_gce_interface_ipv4_nic0", "10.11.2.7"),
            ("__meta_gce_label_cluster_num", "1"),
            ("__meta_gce_label_cluster_retention", "1m"),
            ("__meta_gce_label_env", "play"),
            ("__meta_gce_label_goog_dm", "play-deployment"),
            ("__meta_gce_label_type", "vmagent"),
            (
                "__meta_gce_machine_type",
                "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/zones/us-east1-b/machineTypes/f1-micro",
            ),
            ("__meta_gce_metadata_gce_container_declaration", "foobar"),
            (
                "__meta_gce_network",
                "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/global/networks/default",
            ),
            ("__meta_gce_private_ip", "10.11.2.7"),
            ("__meta_gce_project", "proj-1"),
            (
                "__meta_gce_subnetwork",
                "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/regions/us-east1/subnetworks/play-1m-1-snw",
            ),
            ("__meta_gce_tags", ",play,play-1m-1,vmagent,"),
            ("__meta_gce_zone", "https://www.googleapis.com/compute/v1/projects/victoriametrics-test/zones/us-east1-b"),
        ])],
    );
}

/// A throwaway key which signs nothing of value.
const TEST_KEY: &str = include_str!("../../../testdata/tls/server.key");

#[test]
fn discovers_with_a_service_account_and_hides_secrets() {
    let srv = Server::new(|req| {
        let path = req.path.split('?').next().unwrap_or("");
        match path {
            "/token" if req.body.contains("jwt-bearer") => ok(r#"{"access_token":"tkn","expires_in":3600}"#),
            "/token" => status(401, "SEKRET-body"),
            "/computeMetadata/v1/project/project-id" => ok("proj"),
            "/compute/v1/projects/proj/zones" if req.header("authorization") == "Bearer tkn" => {
                ok(r#"{"items":[{"name":"z1"}]}"#)
            }
            "/compute/v1/projects/proj/zones/z1/instances" => {
                ok(r#"{"items":[{"id":"1","networkInterfaces":[{"networkIP":"10.0.0.1"}]}]}"#)
            }
            _ => status(404, "not found"),
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("credentials.json");
    let endpoints =
        || Endpoints { metadata: srv.url.clone(), compute: srv.url.clone(), credentials_file: Some(file.clone()) };
    let account = serde_json::json!({
        "type": "service_account", "client_email": "a@b", "private_key": TEST_KEY,
        "token_uri": format!("{}/token", srv.url),
    });
    std::fs::write(&file, account.to_string()).unwrap();
    let sdc = SdConfig { zone: vec!["*".into()], ..SdConfig::default() };
    let api = sdc.new_api_with(endpoints()).unwrap();
    assert_eq!(api.zones, ["z1"]);
    let got = api.instances_labels();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].get("__address__"), b"10.0.0.1:80");

    let user = serde_json::json!({
        "type": "authorized_user", "client_id": "c", "client_secret": "SEKRET1", "refresh_token": "SEKRET2",
        "token_uri": format!("{}/token", srv.url),
    });
    std::fs::write(&file, user.to_string()).unwrap();
    let err = format!("{:#}", sdc.new_api_with(endpoints()).err().unwrap());
    std::fs::write(&file, r#"{"type":"service_account","private_key":"SEKRET3"}"#).unwrap();
    let bad_key = format!("{:#}", sdc.new_api_with(endpoints()).err().unwrap());
    for s in [err, bad_key] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}

#[test]
fn errors_do_not_echo_the_response_body() {
    let server = Server::new(|_| ok("S3CRET_BODY"));
    let endpoints = Endpoints { metadata: server.url.clone(), compute: server.url.clone(), credentials_file: None };
    let client = crate::discovery::raw::RawClient::new("test_gce", None, None, std::time::Duration::from_secs(5));
    let err = format!("{:#}", endpoints.current_zone(&client).unwrap_err());
    assert!(!err.contains("S3CRET_BODY") && err.contains("11 bytes"), "{err}");
}
