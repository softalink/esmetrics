#![allow(clippy::needless_update)] // Struct literals converted from Go.
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::api::*;
use super::machine::*;
use super::*;
use crate::discovery::testutil::{Server, labels, ok, status};
use crate::discoveryutil::test_equal_labelss;

mod api {
    use super::*;

    fn getenv_of(vars: HashMap<&'static str, String>) -> impl Fn(&str) -> String {
        move |name| vars.get(name).cloned().unwrap_or_default()
    }

    fn workload_identity() -> SdConfig {
        SdConfig { authentication_method: "WorkloadIdentity".into(), ..SdConfig::default() }
    }

    #[test]
    fn get_refresh_token_func_workload_identity() {
        let srv = Server::new(|req| {
            let form = esm_http::url::Values::parse(&req.body);
            if req.method != "POST"
                || req.header("content-type") != "application/x-www-form-urlencoded"
                || form.get("grant_type") != "client_credentials"
                || form.get("client_assertion_type") != "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
                || form.get("scope") != "https://management.azure.com/.default"
            {
                return status(400, "unexpected request");
            }
            let token = format!("{} {} {}", req.path, form.get("client_id"), form.get("client_assertion"));
            ok(serde_json::json!({"access_token": token, "expires_in": 3599}).to_string())
        });
        let dir = tempfile::tempdir().unwrap();
        let token_file = dir.path().join("token");
        let getenv = getenv_of(HashMap::from([
            ("AZURE_TENANT_ID", "some-tenant".to_owned()),
            ("AZURE_CLIENT_ID", "some-client".to_owned()),
            ("AZURE_FEDERATED_TOKEN_FILE", token_file.to_string_lossy().into_owned()),
        ]));
        let env = CloudEnvironment {
            active_directory_endpoint: srv.url.clone(),
            resource_manager_endpoint: "https://management.azure.com".into(),
        };
        let (refresh_token, _client) = get_refresh_token_func(&workload_identity(), ".", &env, &getenv).unwrap();
        let f = |assertion: &str, want: &str| {
            std::fs::write(&token_file, assertion).unwrap();
            let (token, expires_in) = refresh_token().unwrap();
            assert_eq!(token, want);
            assert_eq!(expires_in, std::time::Duration::from_secs(3599));
        };
        // The token file must be read on every refresh, since Kubernetes rotates it.
        f("assertion-1\n", "/some-tenant/oauth2/v2.0/token some-client assertion-1\n");
        f("assertion-2", "/some-tenant/oauth2/v2.0/token some-client assertion-2");
    }

    #[test]
    fn get_refresh_token_func_workload_identity_failure() {
        let f = |tenant_id: &str, client_id: &str, token_file: &str| {
            let getenv = getenv_of(HashMap::from([
                ("AZURE_TENANT_ID", tenant_id.to_owned()),
                ("AZURE_CLIENT_ID", client_id.to_owned()),
                ("AZURE_FEDERATED_TOKEN_FILE", token_file.to_owned()),
            ]));
            let env = cloud_env_by_name("AZURECLOUD", &getenv).unwrap();
            assert!(get_refresh_token_func(&workload_identity(), ".", &env, &getenv).is_err(), "expecting an error");
        };
        f("", "client", "/token");
        f("tenant", "", "/token");
        f("tenant", "client", "");
    }

    #[test]
    fn parse_token_expiry() {
        let f = |data: &str, want: i64| {
            let tr: TokenResponse = serde_json::from_str(data).unwrap();
            assert_eq!(super::parse_token_expiry(&tr).unwrap(), want);
        };
        f(r#"{"access_token":"foo","expires_in":"3599"}"#, 3599);
        f(r#"{"access_token":"foo","expires_in":3599}"#, 3599);
    }
}

#[test]
fn append_machine_labels() {
    let f = |name: &str, vms: Vec<VirtualMachine>, want: Vec<Labels<'static>>| {
        let sdc = SdConfig { subscription_id: "some-id".into(), ..SdConfig::default() };
        let got = super::append_machine_labels(&vms, 80, &sdc);
        assert!(!name.is_empty());
        test_equal_labelss(&got, &want);
    };
    f(
        "single vm",
        vec![VirtualMachine {
            name: "vm-1".into(),
            id: "id-2".into(),
            r#type: "Azure".into(),
            location: "eu-west-1".into(),
            properties: VirtualMachineProperties {
                os_profile: OsProfile { computer_name: "test-1".into(), ..Default::default() },
                storage_profile: StorageProfile {
                    os_disk: OsDisk { os_type: "Linux".into(), ..Default::default() },
                    ..Default::default()
                },
                hardware_profile: HardwareProfile { vm_size: "big".into(), ..Default::default() },
                ..Default::default()
            },
            tags: BTreeMap::from([("key-1".into(), "value-1".into())]),
            ip_addresses: vec![VmIpAddress { private_ip: "10.10.10.1".into(), ..Default::default() }],
            ..Default::default()
        }],
        vec![labels(&[
            ("__address__", "10.10.10.1:80"),
            ("__meta_azure_machine_id", "id-2"),
            ("__meta_azure_subscription_id", "some-id"),
            ("__meta_azure_machine_os_type", "Linux"),
            ("__meta_azure_machine_name", "vm-1"),
            ("__meta_azure_machine_computer_name", "test-1"),
            ("__meta_azure_machine_location", "eu-west-1"),
            ("__meta_azure_machine_private_ip", "10.10.10.1"),
            ("__meta_azure_machine_size", "big"),
            ("__meta_azure_machine_tag_key_1", "value-1"),
        ])],
    );
}

#[test]
fn get_virtual_machines_success() {
    let f = |name: &str, want: Vec<VirtualMachine>, responses: [&'static str; 5]| {
        let calls = AtomicUsize::new(0);
        let srv = Server::new(move |req| {
            let path = req.path.split('?').next().unwrap_or("");
            let path = esm_http::url::path_unescape(path).unwrap();
            if path.contains(
                "/providers/Microsoft.Compute/virtualMachineScaleSets/{virtualMachineScaleSetName}/virtualMach",
            ) {
                ok(responses[3])
            } else if req.path.contains("/providers/Microsoft.Compute/virtualMachineScaleSets?api-version=2022-03-01") {
                ok(responses[2])
            } else if path.contains("/networkInterfaces/") {
                ok(responses[4])
            } else if path.contains("/providers/Microsoft.Compute/virtualMachines") {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    // With `nextLink`.
                    let next = format!("http://{}/providers/Microsoft.Compute/virtualMachines", req.header("host"));
                    ok(responses[0].replacen("{nextLinkPlaceHolder}", &next, 1))
                } else {
                    ok(responses[1])
                }
            } else {
                status(404, format!("API path not found: {path}"))
            }
        });
        let client = std::sync::Arc::new(HttpSettings::default().new_client(".", &srv.url).unwrap());
        let api_server_host = esm_http::url::Url::parse(client.api_server()).unwrap().hostname().to_owned();
        let api = ApiConfig {
            client,
            auth_client: None,
            port: 80,
            resource_group: "some-resource-group".into(),
            subscription_id: "some-id".into(),
            refresh_token: Box::new(|| Ok(("auth-token".to_owned(), std::time::Duration::ZERO))),
            token: parking_lot::Mutex::new((String::new(), 0)),
            api_server_host,
        };
        let got = get_virtual_machines(&api).unwrap();
        assert_eq!(got, want, "{name}");
        api.stop();
    };
    f("discover single vm", vec![VirtualMachine { name: "{virtualMachineName}".into(), id: "/subscriptions/{subscriptionId}/resourceGroups/{resourceGroupName}/providers/Microsoft.Compute/virtualMachines/{virtualMachineName}".into(), location: "eastus".into(), r#type: "Microsoft.Compute/virtualMachines".into(), properties: VirtualMachineProperties { network_profile: NetworkProfile { network_interfaces: vec![NetworkInterfaceReference { id: "/subscriptions/{subscriptionId}/resourceGroups/{resourceGroupName}/providers/Microsoft.Network/networkInterfaces/{networkInterfaceName}".into(), ..Default::default() }], ..Default::default() }, os_profile: OsProfile { computer_name: "Test".into(), ..Default::default() }, storage_profile: StorageProfile { os_disk: OsDisk { os_type: "Windows".into(), ..Default::default() }, ..Default::default() }, ..Default::default() }, ip_addresses: vec![VmIpAddress { public_ip: "20.30.40.50".into(), private_ip: "172.20.2.4".into(), ..Default::default() }], tags: Default::default(), ..Default::default() }], [r#"
{
  "value": [
    { "id": "/some-vm/id",
      "properties": {
        "vmId": "{vmId}",
        "storageProfile": {
          "imageReference": {
            "publisher": "MicrosoftWindowsServer",
            "offer": "WindowsServer",
            "sku": "2012-R2-Datacenter",
            "version": "4.127.20170406",
            "exactVersion": "aaaaaaaaaaaaa",
            "sharedGalleryImageId": "aaaaaaaaaaaaaaa",
            "communityGalleryImageId": "aaaa",
            "id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
          },
          "osDisk": {
            "osType": "Windows",
            "name": "test",
            "createOption": "FromImage",
            "vhd": {
              "uri": "https://{storageAccountName}.blob.core.windows.net/{containerName}/{vhdName}.vhd"
            },
            "caching": "None",
            "diskSizeGB": 127,
            "encryptionSettings": {
              "diskEncryptionKey": {
                "secretUrl": "aaaaaaaaa",
                "sourceVault": {
                  "id": "/subscriptions/{subscriptionId}/resourceGroups/{resourceGroupName}/providers/Microsoft.Compute/availabilitySets/{availabilitySetName}"
                }
              },
              "keyEncryptionKey": {
                "keyUrl": "aaaaaaaaaaaaa",
                "sourceVault": {
                  "id": "/subscriptions/{subscriptionId}/resourceGroups/{resourceGroupName}/providers/Microsoft.Compute/availabilitySets/{availabilitySetName}"
                }
              },
              "enabled": true
            },
            "image": {
              "uri": "https://{storageAccountName}.blob.core.windows.net/{containerName}/{vhdName}.vhd"
            },
            "writeAcceleratorEnabled": true,
            "diffDiskSettings": {
              "option": "Local",
              "placement": "CacheDisk"
            },
            "managedDisk": {
              "storageAccountType": "Standard_LRS",
              "diskEncryptionSet": {
                "id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaa"
              },
              "securityProfile": {
                "securityEncryptionType": "VMGuestStateOnly",
                "diskEncryptionSet": {
                  "id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }
              },
              "id": "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/disks/testingexcludedisk_OsDisk_1_74cdaedcea50483d9833c96adefa100f"
            },
            "deleteOption": "Delete"
          },
          "dataDisks": []
        },
        "osProfile": {
          "computerName": "Test",
          "adminUsername": "Foo12"
        },
        "networkProfile": {
          "networkInterfaces": [
            {
              "id": "/subscriptions/{subscriptionId}/resourceGroups/{resourceGroupName}/providers/Microsoft.Network/networkInterfaces/{networkInterfaceName}",
              "properties": {
                "primary": true,
                "deleteOption": "Delete"
              }
            }
          ],
          "networkApiVersion": "2020-11-01"
        }
      },
      "type": "Microsoft.Compute/virtualMachines",
      "location": "eastus",
      "tags": {},
      "id": "/subscriptions/{subscriptionId}/resourceGroups/{resourceGroupName}/providers/Microsoft.Compute/virtualMachines/{virtualMachineName}",
      "name": "{virtualMachineName}"
    }
  ],
  "nextLink": "{nextLinkPlaceHolder}"
}"#, r#"{
  "value": [],
  "nextLink": ""
}"#, "{}", "{}", r#"{
  "name": "test-nic",
  "properties": {
    "ipConfigurations": [
      {
        "name": "ipconfig1",
        "properties": {
          "privateIPAddress": "172.20.2.4",
          "publicIPAddress": {
            "properties": {
              "ipAddress": "20.30.40.50"
            }
          },
          "primary": true
        }
      }
    ],
    "primary": true
  },
  "type": "Microsoft.Network/networkInterfaces"
}"#]);
    f("discover vm with scaleSet", vec![VirtualMachine { name: "{vmss-vm-name}".into(), id: "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0".into(), location: "westus".into(), r#type: "Microsoft.Compute/virtualMachines".into(), properties: VirtualMachineProperties { network_profile: NetworkProfile { network_interfaces: vec![NetworkInterfaceReference { id: "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0/networkInterfaces/vmsstestnetconfig5415".into(), ..Default::default() }, NetworkInterfaceReference { id: "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0/networkInterfaces/vmsstestnetconfig5415".into(), ..Default::default() }], ..Default::default() }, os_profile: OsProfile { computer_name: "test000000".into(), ..Default::default() }, storage_profile: StorageProfile { os_disk: OsDisk { os_type: "Windows".into(), ..Default::default() }, ..Default::default() }, ..Default::default() }, scale_set: "{virtualMachineScaleSetName}".into(), ip_addresses: vec![VmIpAddress { public_ip: "20.30.40.50".into(), private_ip: "172.20.2.4".into(), ..Default::default() }, VmIpAddress { public_ip: "20.30.40.50".into(), private_ip: "172.20.2.4".into(), ..Default::default() }], tags: Default::default(), ..Default::default() }, VirtualMachine { name: "{vmss-vm-name}".into(), id: "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/15".into(), location: "westp".into(), r#type: "Microsoft.Compute/virtualMachines".into(), properties: VirtualMachineProperties { network_profile: NetworkProfile { network_interfaces: vec![NetworkInterfaceReference { id: "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0/networkInterfaces/vmsstestnetconfig5415".into(), ..Default::default() }], ..Default::default() }, os_profile: OsProfile { computer_name: "test-15".into(), ..Default::default() }, storage_profile: StorageProfile { os_disk: OsDisk { os_type: "Linux".into(), ..Default::default() }, ..Default::default() }, ..Default::default() }, scale_set: "{virtualMachineScaleSetName}".into(), ip_addresses: vec![VmIpAddress { public_ip: "20.30.40.50".into(), private_ip: "172.20.2.4".into(), ..Default::default() }], tags: Default::default(), ..Default::default() }], ["{}", "{}", r#"{
  "value": [
    {
      "sku": {
        "tier": "Standard",
        "capacity": 3,
        "name": "Standard_D1_v2"
      },
      "location": "westus",
      "properties": { },
      "id": "/subscriptions/{subscription-id}/resourceGroups/{resourceGroupName}/providers/Microsoft.Compute/virtualMachineScaleSets/{virtualMachineScaleSetName}",
      "name": "{virtualMachineScaleSetName}",
      "type": "Microsoft.Compute/virtualMachineScaleSets",
      "tags": {
        "key8425": "aaa"
      }
    }
  ],
  "nextLink": ""
}"#, r#"
{
  "value": [
    {
      "name": "{vmss-vm-name}",
      "id": "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0",
      "type": "Microsoft.Compute/virtualMachines",
      "location": "westus",
      "tags": {},
      "properties": {
        "storageProfile": {
          "osDisk": {
            "osType": "Windows"
          }
        },
        "osProfile": {
          "computerName": "test000000"
        },
        "networkProfile": {
          "networkInterfaces": [
            {
              "id": "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0/networkInterfaces/vmsstestnetconfig5415",
              "properties": {
                "primary": true,
                "deleteOption": "Delete"
              }
            },
            {
              "id": "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0/networkInterfaces/vmsstestnetconfig5415",
              "properties": {
                "primary": true,
                "deleteOption": "Delete"
              }
            }
          ]
        },
        "licenseType": "aaaaaaaaaa",
        "protectionPolicy": {
          "protectFromScaleIn": true,
          "protectFromScaleSetActions": true
        }
      }
    },
    {
      "name": "{vmss-vm-name}",
      "id": "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/15",
      "type": "Microsoft.Compute/virtualMachines",
      "location": "westp",
      "tags": {},
      "properties": {
        "storageProfile": {
          "osDisk": {
            "osType": "Linux"
          }
        },
        "osProfile": {
          "computerName": "test-15"
        },
        "networkProfile": {
          "networkInterfaces": [
            {
              "id": "/subscriptions/{subscription-id}/resourceGroups/myResourceGroup/providers/Microsoft.Compute/virtualMachineScaleSets/{vmss-name}/virtualMachines/0/networkInterfaces/vmsstestnetconfig5415",
              "properties": {
                "primary": true,
                "deleteOption": "Delete"
              }
            }
          ]
        },
        "licenseType": "aaaaaaaaaa"
      }
    }

  ],
  "nextLink": ""
}"#, r#"{
  "name": "test-nic",
  "properties": {
    "ipConfigurations": [
      {
        "name": "ipconfig1",
        "properties": {
          "privateIPAddress": "172.20.2.4",
          "publicIPAddress": {
            "properties": {
              "ipAddress": "20.30.40.50"
            }
          },
          "primary": true
        }
      }
    ],
    "primary": true
  },
  "type": "Microsoft.Network/networkInterfaces"
}"#]);
}

#[test]
fn secrets_stay_out_of_errors_and_yaml() {
    let srv = Server::new(|_| status(401, "SEKRET-body"));
    let sdc = SdConfig {
        subscription_id: "s".into(),
        tenant_id: "t".into(),
        client_id: "c".into(),
        client_secret: Some(Secret("SEKRET1".into())),
        ..SdConfig::default()
    };
    let env =
        CloudEnvironment { active_directory_endpoint: srv.url.clone(), resource_manager_endpoint: srv.url.clone() };
    let (refresh_token, _client) = get_refresh_token_func(&sdc, ".", &env, &|_| String::new()).unwrap();
    let err = format!("{:#}", refresh_token().unwrap_err());
    assert_eq!(srv.requests()[0].method, "POST");
    assert!(srv.requests()[0].body.contains("client_secret=SEKRET1"));
    for s in [err, crate::yamlconv::emit(&crate::discovery::SdConfig::to_yaml(&sdc))] {
        assert!(!s.contains("SEKRET"), "{s}");
    }
}

#[test]
fn token_expiry_errors_do_not_echo_the_response() {
    for body in [r#"{"expires_in":"S3CRET_BODY"}"#, r#"{"expires_on":"S3CRET_BODY"}"#] {
        let tr: TokenResponse = serde_json::from_str(body).unwrap();
        let err = parse_token_expiry(&tr).unwrap_err().to_string();
        assert!(!err.contains("S3CRET_BODY"), "{err}");
    }
}

#[test]
fn next_link_errors_do_not_quote_the_response() {
    let srv = Server::new(|_| ok(r#"{"value":[],"nextLink":"http://s3cret-host/x"}"#));
    let client = std::sync::Arc::new(HttpSettings::default().new_client(".", &srv.url).unwrap());
    let api = ApiConfig {
        client,
        auth_client: None,
        port: 80,
        resource_group: String::new(),
        subscription_id: "some-id".into(),
        refresh_token: Box::new(|| Ok(("auth-token".to_owned(), std::time::Duration::ZERO))),
        token: parking_lot::Mutex::new((String::new(), 0)),
        api_server_host: "127.0.0.1".into(),
    };
    let err = format!("{:#}", get_virtual_machines(&api).unwrap_err());
    api.stop();
    assert!(err.contains("unexpected nextLink host") && !err.contains("s3cret"), "{err}");
}
