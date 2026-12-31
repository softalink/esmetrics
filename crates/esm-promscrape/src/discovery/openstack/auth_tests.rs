#![allow(clippy::needless_update)] // Struct literals converted from Go.
use super::*;
use esm_http::promauth::Secret;

#[test]
fn build_auth_request_body_failure() {
    assert!(build_auth_request_body(&SdConfig::default()).is_err(), "expecting non-nil error");
}

#[test]
fn build_auth_request_body_success() {
    let f = |sdc: SdConfig, want: &str| {
        let got = build_auth_request_body(&sdc).unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), want);
    };
    f(
        SdConfig {
            username: "some-user".into(),
            password: Some(Secret("some-password".into())),
            domain_name: "some-domain".into(),
            ..Default::default()
        },
        r#"{"auth":{"identity":{"methods":["password"],"password":{"user":{"name":"some-user","password":"some-password","domain":{"name":"some-domain"}}}},"scope":{"domain":{"name":"some-domain"}}}}"#,
    );
    f(
        SdConfig {
            application_credential_id: "some-id".into(),
            application_credential_secret: Some(Secret("some-secret".into())),
            ..Default::default()
        },
        r#"{"auth":{"identity":{"methods":["application_credential"],"application_credential":{"id":"some-id","secret":"some-secret"}}}}"#,
    );
}

#[test]
fn get_compute_endpoint_url_failure() {
    let catalog = vec![CatalogItem { r#type: "keystone".into(), endpoints: vec![], ..Default::default() }];
    assert!(get_compute_endpoint_url(&catalog, "", "").is_err(), "expecting non-nil error");
}

#[test]
fn get_compute_endpoint_url_success() {
    let catalog = vec![
        CatalogItem {
            r#type: "compute".into(),
            endpoints: vec![Endpoint {
                interface: "private".into(),
                r#type: "compute".into(),
                url: "https://compute.test.local:8083/v2.1".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        CatalogItem { r#type: "keystone".into(), endpoints: vec![], ..Default::default() },
    ];
    let url = get_compute_endpoint_url(&catalog, "private", "").unwrap();
    assert_eq!(url.to_string(), "https://compute.test.local:8083/v2.1");
}
