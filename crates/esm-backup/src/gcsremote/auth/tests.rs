use esm_http::tls::TlsConfig;

use super::*;
use crate::Context;
use crate::testutil::{Answer, Server};

const TEST_KEY: &str = include_str!("../../../../esm-promscrape/testdata/tls/server.key");

fn new_source(json: &serde_json::Value, env: Env<'_>) -> Result<TokenSource> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("creds.json");
    std::fs::write(&path, json.to_string()).unwrap();
    let http = HttpClient::new(&Context::default(), "test_gcs_client", TlsConfig::default());
    TokenSource::new(http, if json.is_null() { "" } else { path.to_str().unwrap() }, env)
}

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn gets_and_caches_tokens() {
    let server = Server::start(|r| {
        let form = Values::parse(r.body_str());
        let token = match form.get("grant_type") {
            "refresh_token" => {
                assert_eq!((form.get("client_id"), form.get("client_secret")), ("id", "s"));
                form.get("refresh_token").to_owned()
            }
            "" => {
                assert_eq!(r.headers.value("Metadata-Flavor"), "Google");
                assert_eq!(r.path, "/computeMetadata/v1/instance/service-accounts/default/token");
                "metadata".to_owned()
            }
            _ => {
                let parts: Vec<Vec<u8>> =
                    form.get("assertion").split('.').map(|p| URL_SAFE_NO_PAD.decode(p).unwrap()).collect();
                assert_eq!(parts.len(), 3);
                let claims: serde_json::Value = serde_json::from_slice(&parts[1]).unwrap();
                assert_eq!(claims["scope"], SCOPES);
                claims["iss"].as_str().unwrap().to_owned()
            }
        };
        Answer::new(200, format!(r#"{{"access_token":"{token}","expires_in":3600}}"#))
    });
    let f = |json: serde_json::Value, env: Env<'_>, want: &str| {
        let source = new_source(&json, env).unwrap();
        assert_eq!(source.token().unwrap(), want);
        assert_eq!(source.token().unwrap(), want);
        assert_eq!(server.take_requests().len(), 1);
    };
    let uri = server.url.as_str();
    f(
        serde_json::json!({"type": "service_account", "client_email": "a@b", "private_key": TEST_KEY, "token_uri": uri}),
        &no_env,
        "a@b",
    );
    f(
        serde_json::json!({"type": "authorized_user", "client_id": "id", "client_secret": "s", "refresh_token": "r", "token_uri": uri}),
        &no_env,
        "r",
    );
    let host = uri.strip_prefix("http://").unwrap();
    let env = |name: &str| (name == "GCE_METADATA_HOST").then(|| host.to_owned());
    f(serde_json::Value::Null, &env, "metadata");
}

#[test]
fn errors_hide_secrets() {
    let secret = "TOPSECRET";
    let server = Server::start(|r| Answer::new(400, r.body.clone()));
    let user = serde_json::json!({"type": "authorized_user", "refresh_token": secret, "token_uri": server.url});
    let err = format!("{:#}", new_source(&user, &no_env).unwrap().token().unwrap_err());
    assert!(err.starts_with("cannot fetch token: unexpected status code 400; response: "), "{err}");
    assert!(!err.contains(secret), "{err}");
    // Permanent errors aren't retried.
    assert_eq!(server.take_requests().len(), 1);

    let f = |json: serde_json::Value, want: &str| {
        let err = format!("{:#}", new_source(&json, &no_env).map(drop).unwrap_err());
        assert!(err.contains(want) && !err.contains(secret), "{err}");
    };
    f(serde_json::json!({"type": "service_account", "private_key": secret}), "`private_key` isn't a PEM private key");
    f(serde_json::json!(secret), "unsupported unidentified file type");
    f(serde_json::json!({"type": "external_account"}), r#"unsupported filetype "external_account""#);
    f(serde_json::json!({"universe_domain": "x.y"}), r#"unsupported universe_domain "x.y""#);
}
