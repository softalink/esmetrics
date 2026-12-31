//! Ports of `config_test.go` and `tls_test.go`.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use parking_lot::Mutex;
use rustls::pki_types::CertificateDer;
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};

use super::options::parse_headers;
use super::yaml;
use super::*;
use crate::client::{Client, Request};
use crate::httputil::new_transport;
use crate::tls::{provider, x509_key_pair};

fn http_client_config(data: &str) -> HttpClientConfig {
    HttpClientConfig::from_yaml(&yaml::parse(data).unwrap()).unwrap()
}

fn oauth2_config(data: &str) -> anyhow::Result<OAuth2Config> {
    OAuth2Config::from_yaml(&yaml::parse(data)?)
}

/// A token endpoint; returns its URL and the `Accept` header of the last request.
fn mock_token_server() -> (String, Arc<Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let accept = Arc::new(Mutex::new(String::new()));
    let seen = Arc::clone(&accept);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let request = read_request(&mut conn);
            let header = request.lines().find_map(|l| l.strip_prefix("Accept: "));
            *seen.lock() = header.unwrap_or("").to_owned();
            let body = r#"{"access_token":"test-oauth2-token","token_type": "Bearer"}"#;
            let _ = write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, accept)
}

/// Reads the head and the `Content-Length` body of a request.
fn read_request(conn: &mut impl Read) -> String {
    let mut data = Vec::new();
    let mut buf = [0; 1024];
    loop {
        let n = conn.read(&mut buf).unwrap_or(0);
        data.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&data);
        let done = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
            let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: "));
            body.len() >= length.map_or(0, |l| l.parse().unwrap())
        });
        if done || n == 0 {
            return text.into_owned();
        }
    }
}

#[test]
fn options_new_config_failure() {
    let f = |data: &str| {
        let result = http_client_config(data).new_config("");
        assert!(result.is_err(), "{data}");
    };

    // authorization: both credentials and credentials_file are set
    f(r#"
authorization:
  credentials: foo-bar
  credentials_file: testdata/test_secretfile.txt
"#);
    // basic_auth: both authorization and basic_auth are set
    f(r#"
authorization:
  credentials: foo-bar
basic_auth:
  username: user
  password: pass
"#);
    // basic_auth: empty basic_auth section
    f(r#"
basic_auth: {}
"#);
    // basic_auth: both username and username_file are set
    f(r#"
basic_auth:
  username: foo
  username_file: testdata/test_secretfile.txt
"#);
    // basic_auth: both password and password_file are set
    f(r#"
basic_auth:
  username: user
  password: pass
  password_file: testdata/test_secretfile.txt
"#);
    // bearer_token: both authorization and bearer_token are set
    f(r#"
authorization:
  credentials: foo-bar
bearer_token: bearer-aaa
"#);
    // bearer_token: both basic_auth and bearer_token are set
    f(r#"
bearer_token: bearer-aaa
basic_auth:
  username: user
  password: pass
"#);
    // bearer_token_file: both authorization and bearer_token_file are set
    f(r#"
authorization:
  credentials: foo-bar
bearer_token_file: testdata/test_secretfile.txt
"#);
    // bearer_token_file: both basic_auth and bearer_token_file are set
    f(r#"
bearer_token_file: testdata/test_secretfile.txt
basic_auth:
  username: user
  password: pass
"#);
    // both bearer_token_file and bearer_token are set
    f(r#"
bearer_token_file: testdata/test_secretfile.txt
bearer_token: foo-bar
"#);
    // oauth2: both oauth2 and authorization are set
    f(r#"
authorization:
  credentials: foo-bar
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
"#);
    // oauth2: both oauth2 and basic_auth are set
    f(r#"
basic_auth:
  username: user
  password: pass
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
"#);
    // oauth2: both oauth2 and bearer_token are set
    f(r#"
bearer_token: foo-bar
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
"#);
    // oauth2: both oauth2 and bearer_token_file are set
    f(r#"
bearer_token_file: testdata/test_secretfile.txt
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
"#);
    // oauth2: missing client_id
    f(r#"
oauth2:
  client_secret: some-secret
  token_url: http://some-url
"#);
    // oauth2: invalid inline tls config
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  tls_config:
    key: foobar
    cert: baz
"#);
    // oauth2: invalid ca at tls_config
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  tls_config:
    ca: foobar
"#);
    // oauth2: invalid min_version at tls_config
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  tls_config:
    min_version: foobar
"#);
    // oauth2: invalid proxy_url
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  proxy_url: ":invalid-proxy-url"
"#);
    // oauth2: invalid headers (missing colon)
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  headers:
  - "InvalidHeader"
"#);
    // tls_config: invalid ca
    f(r#"
tls_config:
  ca: foobar
"#);
    // invalid headers
    f(r#"
headers:
- foobar
"#);
}

#[test]
fn oauth2_config_parse_failure() {
    let f = |data: &str| assert!(oauth2_config(data).is_err(), "{data}");

    // invalid yaml
    f("afdsfds");
    // unknown fields
    f("foobar: baz");
}

#[test]
fn oauth2_config_validate_failure() {
    let f = |data: &str| assert!(oauth2_config(data).unwrap().validate().is_err(), "{data}");

    // empty client_id
    f(r#"
client_secret: some-secret
token_url: http://some-url
"#);
    // missing client_secret and client_secret_file
    f(r#"
client_id: some-id
token_url: http://some-url/
"#);
    // client_secret and client_secret_file are set simultaneously
    f(r#"
client_id: some-id
client_secret: some-secret
client_secret_file: testdata/test_secretfile.txt
token_url: http://some-url/
"#);
    // missing token_url
    f(r#"
client_id: some-id
client_secret: some-secret
"#);
}

#[test]
fn oauth2_config_validate_success() {
    let f = |data: &str| oauth2_config(data).unwrap().validate().unwrap();

    f(r#"
client_id: some-id
client_secret: some-secret
token_url: http://some-url/
proxy_url: http://some-proxy/abc
scopes: [read, write, execute]
endpoint_params:
  foo: bar
  abc: def
tls_config:
  insecure_skip_verify: true
"#);
}

#[test]
fn config_get_auth_header_failure() {
    let f = |data: &str| {
        let config = http_client_config(data).new_config("").unwrap();
        // Verify that GetAuthHeader() returns error
        assert!(config.get_auth_header().is_err(), "{data}");
        // Verify that SetHeaders() returns error
        let mut request = Request::get("http://foo").unwrap();
        assert!(config.set_headers(&mut request, true).is_err(), "{data}");
        // Verify that the tls cert cannot be loaded properly if it exists
        if let Some(f) = &config.get_tls_cert {
            assert!(f().is_err(), "{data}");
        }
    };

    // oauth2 with invalid proxy_url
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  proxy_url: invalid-proxy-url
"#);
    // oauth2 with non-existing client_secret_file
    f(r#"
oauth2:
  client_id: some-id
  client_secret_file: non-existing-file
  token_url: http://some-url
"#);
    // non-existing root ca file for oauth2
    f(r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: http://some-url
  tls_config:
    ca_file: non-existing-file
"#);
    // basic auth via non-existing username file
    f(r#"
basic_auth:
  username_file: non-existing-file
  password: foobar
"#);
    // basic auth via non-existing password file
    f(r#"
basic_auth:
  username: user
  password_file: non-existing-file
"#);
    // bearer token via non-existing file
    f(r#"
bearer_token_file: non-existing-file
"#);
    // authorization creds via non-existing file
    f(r#"
authorization:
  type: foobar
  credentials_file: non-existing-file
"#);
}

#[test]
fn config_get_auth_header_success() {
    let f = |data: &str, expected: &str| {
        let mut hcc = http_client_config(data);
        if let Some(oauth2) = &mut hcc.oauth2 {
            assert_eq!(oauth2.token_url, "replace-with-mock-url");
            oauth2.token_url = mock_token_server().0;
        }
        let config = hcc.new_config("").unwrap();
        // Verify that cfg.String() returns non-empty value
        assert!(!config.to_string().is_empty());
        // Check that GetAuthHeader() returns the correct header
        config.get_auth_header().unwrap();
        // Make sure that cfg.SetHeaders() properly set Authorization header
        let mut request = Request::get("http://foo").unwrap();
        config.set_headers(&mut request, true).unwrap();
        assert_eq!(request.headers.value("Authorization"), expected, "{data}");
    };

    // Zero config
    f(r#""#, "");
    // no auth config, non-zero tls config
    f(
        r#"
tls_config:
  insecure_skip_verify: true
"#,
        "",
    );
    // no auth config, tls_config with non-existing files
    f(
        r#"
tls_config:
  key_file: non-existing-file
  cert_file: non-existing-file
"#,
        "",
    );
    // no auth config, tls_config with non-existing ca file
    f(
        r#"
tls_config:
  ca_file: non-existing-file
"#,
        "",
    );
    // inline oauth2 config
    f(
        r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  endpoint_params:
    foo: bar
  scopes: [foo, bar]
  token_url: replace-with-mock-url
"#,
        "Bearer test-oauth2-token",
    );
    // oauth2 config with secrets in the file
    f(
        r#"
oauth2:
  client_id: some-id
  client_secret_file: testdata/test_secretfile.txt
  token_url: replace-with-mock-url
"#,
        "Bearer test-oauth2-token",
    );
    // inline basic auth
    f(
        r#"
basic_auth:
  username: user
  password: password
"#,
        "Basic dXNlcjpwYXNzd29yZA==",
    );
    // basic auth via username file
    f(
        r#"
basic_auth:
  username_file: testdata/test_secretfile.txt
"#,
        "Basic c2VjcmV0LWNvbnRlbnQ6",
    );
    // basic auth via password file
    f(
        r#"
basic_auth:
  username: user
  password_file: testdata/test_secretfile.txt
"#,
        "Basic dXNlcjpzZWNyZXQtY29udGVudA==",
    );
    // basic auth via username file and password file
    f(
        r#"
basic_auth:
  username_file: testdata/test_secretfile.txt
  password_file: testdata/test_secretfile.txt
"#,
        "Basic c2VjcmV0LWNvbnRlbnQ6c2VjcmV0LWNvbnRlbnQ=",
    );
    // inline authorization config
    f(
        r#"
authorization:
  type: My-Super-Auth
  credentials: some-password
"#,
        "My-Super-Auth some-password",
    );
    // authorization config via file
    f(
        r#"
authorization:
  type: Foo
  credentials_file: testdata/test_secretfile.txt
"#,
        "Foo secret-content",
    );
    // inline bearer token
    f(
        r#"
bearer_token: some-token
"#,
        "Bearer some-token",
    );
    // bearer token via file
    f(
        r#"
bearer_token_file: testdata/test_secretfile.txt
"#,
        "Bearer secret-content",
    );
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn parse_headers_success() {
    let f = |headers: &[&str]| {
        for (i, (k, v)) in parse_headers(&strings(headers)).unwrap().iter().enumerate() {
            assert_eq!(format!("{k}: {v}"), headers[i]);
        }
    };
    f(&[]);
    f(&["Foo: bar"]);
    f(&["Foo: bar", "A-B-C: d-e-f"]);
}

#[test]
fn parse_headers_failure() {
    let f = |headers: &[&str]| assert!(parse_headers(&strings(headers)).is_err(), "{headers:?}");
    f(&["foo"]);
    f(&["foo bar baz"]);
}

#[test]
fn config_headers() {
    let f = |headers: &[&str], expected: &str| {
        let parsed = parse_headers(&strings(headers)).unwrap();
        let config = Options { headers: strings(headers), ..Options::default() }.new_config().unwrap();
        let mut request = Request::get("http://foo").unwrap();
        assert_eq!(config.headers_no_auth_string(), expected);
        config.set_headers(&mut request, false).unwrap();
        for (k, v) in parsed {
            assert_eq!(request.headers.value(&k), v, "{k}");
        }
    };
    f(&[], "");
    f(&["foo: bar"], "Foo: bar\r\n");
    f(
        &["Foo-Bar: Baz s:sdf", "A:b", "X-Forwarded-For: A-B:c"],
        "Foo-Bar: Baz s:sdf\r\nA: b\r\nX-Forwarded-For: A-B:c\r\n",
    );
}

#[test]
fn oauth2_token_url_headers() {
    let (url, accept) = mock_token_server();
    let mut hcc = http_client_config(
        r#"
oauth2:
  client_id: some-id
  client_secret: some-secret
  token_url: replace-with-mock-url
  headers:
  - "Accept: application/json"
"#,
    );
    hcc.oauth2.as_mut().unwrap().token_url = url;
    let config = hcc.new_config("").unwrap();
    assert_eq!(config.get_auth_header().unwrap(), "Bearer test-oauth2-token");
    assert_eq!(*accept.lock(), "application/json");
}

#[test]
fn config_headers_hash() {
    let f = |headers: &[&str], expected: &str| {
        let config = Options { headers: strings(headers), ..Options::default() }.new_config().unwrap();
        assert_eq!(config.headers_digest, expected);
    };
    f(&[], "digest(headers)=17241709254077376921");
    f(&["foo: bar"], "digest(headers)=16063449615388042431");
    f(&["foo: bar", "X-Forwarded-For: A-B:c"], "digest(headers)=8240238594493248512");
}

// Certificates made once with openssl: a CA, a second unrelated CA, and server and
// client certificates signed by the first one. client1 and client2 share their key.
const CA: &str = include_str!("../../testdata/tls/ca.pem");
const CA2: &str = include_str!("../../testdata/tls/ca2.pem");
const SERVER_CERT: &str = include_str!("../../testdata/tls/server.pem");
const SERVER_KEY: &str = include_str!("../../testdata/tls/server.key");
const CLIENT1_CERT: &str = include_str!("../../testdata/tls/client1.pem");
const CLIENT2_CERT: &str = include_str!("../../testdata/tls/client2.pem");
const CLIENT_KEY: &str = include_str!("../../testdata/tls/client1.key");

fn der(pem: &str) -> CertificateDer<'static> {
    rustls_pemfile::certs(&mut pem.as_bytes()).next().unwrap().unwrap()
}

/// An HTTPS server answering 200; records the client certificate if it requires one.
fn tls_server(require_client_cert: bool) -> (String, Arc<Mutex<Vec<u8>>>) {
    let builder = ServerConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().unwrap();
    let builder = if require_client_cert {
        let mut roots = RootCertStore::empty();
        roots.add(der(CA)).unwrap();
        let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider()).build().unwrap();
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    let key = x509_key_pair(SERVER_CERT.as_bytes(), SERVER_KEY.as_bytes()).unwrap();
    let resolver = Arc::new(rustls::sign::SingleCertAndKey::from(key));
    let config = Arc::new(builder.with_cert_resolver(resolver));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let last = Arc::clone(&seen);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let (config, last) = (Arc::clone(&config), Arc::clone(&last));
            std::thread::spawn(move || {
                let mut stream = StreamOwned::new(ServerConnection::new(config).unwrap(), conn.unwrap());
                // Keep-alive: one response per request until the client goes away.
                while !read_request(&mut stream).is_empty() {
                    if let Some(cert) = stream.conn.peer_certificates().and_then(|c| c.first()) {
                        *last.lock() = cert.to_vec();
                    }
                    if stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").is_err() {
                        break;
                    }
                }
            });
        }
    });
    (url, seen)
}

#[test]
fn tls_config_with_certificates_files_update() {
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, CA).unwrap();
    let (url, _) = tls_server(false);
    let tls = TlsConfig { ca_file: ca_file.display().to_string(), ..TlsConfig::default() };
    let config = Options { tls_config: Some(tls), ..Options::default() }.new_config().unwrap();
    let client = Client::new(config.new_round_tripper(new_transport("test_client")));
    assert_eq!(client.get(&url).unwrap().status, 200);

    // Update CA file with new CA and get config
    std::fs::write(&ca_file, CA2).unwrap();
    // Wait for cert cache expiration
    std::thread::sleep(std::time::Duration::from_secs(2));
    let err = client.get(&url).unwrap_err();
    assert!(format!("{err:#}").contains("certificate"), "{err:#}");
}

#[test]
fn mtls_certificate_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let cert_file = dir.path().join("client_cert.pem");
    let key_file = dir.path().join("client_key.pem");
    std::fs::write(&cert_file, CLIENT1_CERT).unwrap();
    std::fs::write(&key_file, CLIENT_KEY).unwrap();
    let (url, seen) = tls_server(true);
    let tls = TlsConfig {
        ca: CA.to_owned(),
        cert_file: cert_file.display().to_string(),
        key_file: key_file.display().to_string(),
        ..TlsConfig::default()
    };
    let config = Options { tls_config: Some(tls), ..Options::default() }.new_config().unwrap();
    let client = Client::new(config.new_round_tripper(new_transport("test_client")));
    let check = |cert: &str| {
        let response = client.get(&url).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(*seen.lock(), der(cert).to_vec(), "unexpected last seen certificate");
    };
    check(CLIENT1_CERT);

    // update certificate
    std::fs::write(&cert_file, CLIENT2_CERT).unwrap();
    // wait for certificate rotation, it's cached for 1 second by client
    std::thread::sleep(std::time::Duration::from_secs(2));
    check(CLIENT2_CERT);
}

#[test]
fn new_tls_config() {
    // empty certFile, keyFile and caFile
    let config = super::new_tls_config("", "", "", "test", true).unwrap();
    assert_eq!(config.server_name, "test");
    assert!(config.insecure_skip_verify);

    // non-existing CA file
    assert!(super::new_tls_config("", "", "/path/to/nonexisting/cert/file", "test", true).is_err());

    // non-existing cert file
    let config = super::new_tls_config("/path/to/nonexisting/cert/file", "", "", "test", true).unwrap();
    assert!((config.get_client_certificate.as_ref().unwrap())().is_err());
}

#[test]
fn new_tls_transport() {
    let transport = super::new_tls_transport("", "", "", "", false, "test_client").unwrap();
    assert!(transport.tls.server_name.is_empty());
    // Go checks `TLSClientConfig != nil`; here it always exists, so check that it can be used.
    transport.tls.client_config().unwrap();
}

#[test]
fn options_debug_output_hides_secrets() {
    let options = Options {
        bearer_token: "S3CRET1".into(),
        headers: vec!["X-Token: S3CRET2".into()],
        basic_auth: Some(BasicAuthConfig {
            password: Some(Secret("S3CRET3".into())),
            username_file: "http://u:S3CRET17@h/u".into(),
            password_file: "http://u:S3CRET18@h/p".into(),
            ..Default::default()
        }),
        bearer_token_file: "http://u:S3CRET4@h/token".into(),
        authorization: Some(Authorization {
            credentials: Some(Secret("S3CRET5".into())),
            credentials_file: "http://u:S3CRET6@h/c".into(),
            ..Default::default()
        }),
        oauth2: Some(OAuth2Config {
            client_secret: Some(Secret("S3CRET7".into())),
            client_secret_file: "http://u:S3CRET8@h/s".into(),
            token_url: "http://u:S3CRET9@h/token".into(),
            proxy_url: "http://u:S3CRET10@h".into(),
            endpoint_params: [("client_secret".to_owned(), "S3CRET11".to_owned())].into(),
            headers: vec!["Authorization: S3CRET12".into()],
            ..Default::default()
        }),
        tls_config: Some(TlsConfig {
            key: "S3CRET13".into(),
            ca_file: "http://u:S3CRET14@h/ca".into(),
            cert_file: "http://u:S3CRET15@h/cert".into(),
            key_file: "http://u:S3CRET16@h/key".into(),
            ..Default::default()
        }),
        ..Options::default()
    };
    let out = format!("{options:?}");
    assert!(!out.contains("S3CRET") && out.contains("X-Token"), "{out}");
}
