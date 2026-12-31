use std::collections::HashMap;

use esm_http::tls::TlsConfig;

use super::*;
use crate::Context;
use crate::testutil::{Answer, Server};

// The signatures come from the Azure SDK for Go.
#[test]
fn shared_key_signatures() {
    let key = SharedKey::new("acc", "dGVhcG90Cg==").unwrap();
    let f = |method: &str, uri: &str, body: &[u8], headers: &[(&str, &str)], want: &str| {
        let mut request = Request::new(method, &format!("http://127.0.0.1:19102{uri}")).unwrap();
        if !body.is_empty() {
            request = request.with_body(body);
        }
        for (name, value) in headers.iter().chain(&[("x-ms-version", "2026-12-06")]) {
            request.headers.set(name, value);
        }
        key.sign(&mut request, 1_798_395_416);
        assert_eq!(request.headers.value("x-ms-date"), "Sun, 27 Dec 2026 18:16:56 GMT");
        assert_eq!(request.headers.value("Authorization"), format!("SharedKey acc:{want}"), "{method} {uri}");
    };
    f("HEAD", "/acc/buck/a%2Fbackup_complete.ignore", b"", &[], "fXP60Dw2Qz40zItZ9f6YJZ3COJyk7CJ6W5as4xX8k9A=");
    f(
        "GET",
        "/acc/buck?comp=list&prefix=a%2F&restype=container",
        b"",
        &[],
        "gfdbKgiq6/eo2reP9dWS9soDaz+ccpGmd4t5jZmK+5w=",
    );
    let blob = "/acc/buck/a%2Fdata%2Ff6%2F0000000000000002_0000000000000000_0000000000000002";
    f(
        "PUT",
        blob,
        b"6\n",
        &[("Content-Type", "application/octet-stream"), ("x-ms-blob-type", "BlockBlob")],
        "TDrMH4WJR/Ebh/022nJ1G4+4cIWUblgTk8WNvmMHLoA=",
    );
    f(
        "PUT",
        &format!("{blob}?comp=metadata"),
        b"",
        &[("x-ms-meta-b", "q"), ("x-ms-meta-b2", "y"), ("x-ms-meta-ba", "z"), ("x-ms-meta-b_2", "x")],
        "AbqE6Koz7oL90NHEE83urHWOyY25MFZ/D1b6ghSulu0=",
    );
}

fn new_credential(vars: &[(&'static str, &str)]) -> Result<DefaultCredential> {
    let vars: HashMap<_, _> = vars.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
    let env = |name: &str| vars.get(name).cloned();
    let http = HttpClient::new(&Context::default(), "test_az_client", TlsConfig::default());
    let mut creds = DefaultCredential::new(http, &env)?;
    creds.retry_delay = Duration::from_micros(10);
    Ok(creds)
}

#[test]
fn tokens_from_all_sources() {
    let server = Server::start(|r| {
        let form = Values::parse(r.body_str());
        let token = match r.path.as_str() {
            "/t/oauth2/v2.0/token" => {
                assert_eq!(form.get("scope"), "https://storage.azure.com/.default");
                format!("{}-{}{}", form.get("client_id"), form.get("client_secret"), form.get("client_assertion"))
            }
            "/app" => format!("app-{}", r.headers.value("X-IDENTITY-HEADER")),
            "/metadata/identity/oauth2/token" => {
                assert_eq!(r.headers.value("Metadata"), "true");
                assert_eq!(r.query.get("resource"), "https://storage.azure.com");
                format!("vm-{}", r.query.get("client_id"))
            }
            path => panic!("unexpected path {path}"),
        };
        Answer::new(200, format!(r#"{{"access_token":"{token}","expires_in":"3600"}}"#))
    });
    let url = server.url.as_str();
    let f = |vars: &[(&'static str, &str)], want: &str| {
        let vars = [&[("AZURE_AUTHORITY_HOST", url), ("AZURE_POD_IDENTITY_AUTHORITY_HOST", url)], vars].concat();
        let creds = new_credential(&vars).unwrap();
        assert_eq!(creds.token().unwrap(), want);
        assert_eq!(creds.token().unwrap(), want);
        assert_eq!(server.take_requests().len(), 1);
    };
    let ids = [("AZURE_TENANT_ID", "t"), ("AZURE_CLIENT_ID", "id")];
    f(&[&ids[..], &[("AZURE_CLIENT_SECRET", "s")]].concat(), "id-s");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("token").to_str().unwrap().to_owned();
    std::fs::write(&file, "jwt\n").unwrap();
    f(&[&ids[..], &[("AZURE_FEDERATED_TOKEN_FILE", &file)]].concat(), "id-jwt");
    f(&ids, "vm-id");
    f(&[], "vm-");
    f(&[("IDENTITY_ENDPOINT", &format!("{url}/app")), ("IDENTITY_HEADER", "h")], "app-h");
}

#[test]
fn token_errors_hide_secrets() {
    let server = Server::start(|r| {
        let error = serde_json::json!({"error": "invalid_client", "error_description": r.body_str()});
        Answer::new(401, error.to_string())
    });
    let url = server.url.as_str();
    let vars = [
        ("AZURE_AUTHORITY_HOST", url),
        ("AZURE_POD_IDENTITY_AUTHORITY_HOST", url),
        ("AZURE_TENANT_ID", "t"),
        ("AZURE_CLIENT_ID", "id"),
        ("AZURE_CLIENT_SECRET", "TOPSECRET"),
    ];
    let err = format!("{:#}", new_credential(&vars).unwrap().token().unwrap_err());
    assert!(err.contains("EnvironmentCredential: unexpected status code 401: \"invalid_client\""), "{err}");
    assert!(err.contains("WorkloadIdentityCredential: no value for AZURE_FEDERATED_TOKEN_FILE"), "{err}");
    assert!(!err.contains("TOPSECRET"), "{err}");

    let err = new_credential(&[("AZURE_TOKEN_CREDENTIALS", "dev")]).map(drop).unwrap_err().to_string();
    assert!(err.starts_with(r#"unsupported AZURE_TOKEN_CREDENTIALS value "dev""#), "{err}");
}
