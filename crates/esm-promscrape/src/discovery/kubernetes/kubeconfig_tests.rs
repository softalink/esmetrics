#![allow(clippy::needless_update)] // Struct literals converted from Go.
use esm_http::promauth::{BasicAuthConfig, Secret, TlsConfig};

use super::{KubeConfig, new_kube_config};

fn path(name: &str) -> String {
    format!("{}/testdata/kubeconfig/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn parse_kube_config_success() {
    let f = |file: &str, want: KubeConfig| {
        assert_eq!(new_kube_config(&path(file)).unwrap(), want, "{file}");
    };
    f(
        "good_kubeconfig/with_token.yaml",
        KubeConfig { server: "http://some-server:8080".into(), token: "abc".into(), ..Default::default() },
    );
    f(
        "good_kubeconfig/with_tls.yaml",
        KubeConfig {
            server: "https://localhost:6443".into(),
            tls_config: Some(TlsConfig {
                ca: "authority".into(),
                cert: "certificate".into(),
                key: "key".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    f(
        "good_kubeconfig/with_basic.yaml",
        KubeConfig {
            server: "http://some-server:8080".into(),
            basic_auth: Some(BasicAuthConfig {
                password: Some(Secret("secret".into())),
                username: "user1".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
}

#[test]
fn parse_kube_config_fail() {
    let f = |name: &str, file: &str| {
        assert!(new_kube_config(&path(file)).is_err(), "{name}: {file} must return an error");
    };
    f("unsupported options", "bad_kubeconfig/unsupported_fields");
    f("missing server address", "bad_kubeconfig/missing_server.yaml");
}
