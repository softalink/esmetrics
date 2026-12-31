//! Secrets must not reach logs, error texts or marshaled configs, even where Go leaks them.
use yaml_rust2::yaml::Hash;
use yaml_rust2::{Yaml, YamlEmitter};

use crate::httpserver::{Request as ServerRequest, get_request_uri};
use crate::promauth::{HttpClientConfig, Options, ProxyClientConfig, yaml};
use crate::proxy::ProxyUrl;
use crate::pushmetrics::{PushOptions, Pusher};
use crate::url::Url;

fn assert_clean(text: &str) {
    assert!(!text.contains("hunter2"), "secret leaked: {text}");
}

#[test]
fn request_uri_masks_auth_key_for_every_method() {
    for method in ["GET", "POST", "PUT", "DELETE"] {
        for key in ["authKey", "auth%4Bey", "%61%75%74%68%4B%65%79"] {
            let target = format!("/snapshot/create?a=1&{key}=hunter2&b=%20");
            let mut r = ServerRequest::new(method, &target).unwrap();
            let uri = get_request_uri(&mut r);
            assert_clean(&uri);
            assert_eq!(uri, format!("/snapshot/create?a=1&{key}=secret&b=%20"), "{method}");
        }
    }
    let mut r = ServerRequest::new("GET", "/x?a=1;authKey=hunter2").unwrap();
    assert_clean(&get_request_uri(&mut r));
    let mut r = ServerRequest::new("GET", "http://u:hunter2@host/x").unwrap();
    assert_clean(&get_request_uri(&mut r));
}

#[test]
fn request_uri_masks_credentials_of_urls_in_values() {
    let masked = "/x?a=1&target=https%3A%2F%2Fxxxxx%40h%2F%3Ftoken%3Dsecret";
    for value in ["https%3A%2F%2Fu%3Ahunter2%40h%2F%3Ftoken%3Dhunter2", "https://u:hunter2%40h/%3Ftoken=hunter2"] {
        let mut r = ServerRequest::new("GET", &format!("/x?a=1&target={value}")).unwrap();
        assert_eq!(get_request_uri(&mut r), masked);
        let mut r = ServerRequest::new("POST", "/x").unwrap();
        r.headers.set("Content-Type", "application/x-www-form-urlencoded");
        let mut r = r.with_body(format!("a=1&target={value}"));
        assert_eq!(get_request_uri(&mut r), masked);
    }
    // `p` is a password only as a parameter of the request itself.
    let kept = "/x?target=http%3a%2f%2fh%2F%3Fp%3D1&mail=a@b";
    assert_eq!(get_request_uri(&mut ServerRequest::new("GET", kept).unwrap()), kept);
}

#[test]
fn endpoint_params_mask_credentials_of_urls() {
    let config = client_config(
        "oauth2: {client_id: id, endpoint_params: {a: 'http://u:hunter2@h', b: 'http%3A%2F%2Fu%3Ahunter2%40h', c: x@y}}",
    );
    let marshaled = marshal(&config, &ProxyClientConfig::default());
    assert_clean(&marshaled);
    assert!(marshaled.contains("http://xxxxx@h") && marshaled.contains("x@y"), "{marshaled}");
    assert_clean(&format!("{config:?}"));
}

fn marshal(config: &HttpClientConfig, proxy: &ProxyClientConfig) -> String {
    let mut h = Hash::new();
    config.to_yaml(&mut h);
    proxy.to_yaml(&mut h);
    let mut out = String::new();
    YamlEmitter::new(&mut out).dump(&Yaml::Hash(h)).unwrap();
    out
}

fn client_config(text: &str) -> HttpClientConfig {
    HttpClientConfig::from_yaml(&yaml::parse(text).unwrap()).unwrap()
}

fn proxy_config(text: &str) -> ProxyClientConfig {
    ProxyClientConfig::from_yaml(&yaml::parse(text).unwrap()).unwrap()
}

#[test]
fn marshaled_config_masks_secrets_and_still_notices_changes() {
    let text = |secret: &str| {
        format!(
            "tls_config:\n  key: {secret}\n\
             headers: ['Authorization: Bearer {secret}', 'X-Api-Key: {secret}', 'cookie: {secret}', 'X: y']\n\
             oauth2:\n  client_id: id\n  client_secret: s\n  token_url: 'http://u:{secret}@t/?access_token={secret}'\n  \
             proxy_url: 'http://u:{secret}@p'\n  headers: ['X-Auth-Token: {secret}']\n  \
             endpoint_params:\n    refresh_token: {secret}\n    audience: aud\n"
        )
    };
    let proxy_text = |secret: &str| format!("proxy_headers: ['Proxy-Authorization: {secret}', 'My-Auth-Header: raw']");
    let a = (client_config(&text("hunter2")), proxy_config(&proxy_text("hunter2")));
    let b = (client_config(&text("hunter3")), proxy_config(&proxy_text("hunter3")));
    let marshaled = marshal(&a.0, &a.1);
    assert_clean(&marshaled);
    for kept in ["X: y", "audience: aud", "My-Auth-Header: raw"] {
        assert!(marshaled.contains(kept), "{kept} missing in {marshaled}");
    }
    assert_clean(&format!("{a:?}"));
    // Reloading compares the parsed values, not the masked text.
    assert_ne!(a.0, b.0);
    assert_ne!(a.1, b.1);
}

#[test]
fn auth_errors_and_digests_hide_tokens() {
    for text in [
        "bearer_token: hunter2\nbearer_token_file: f",
        "authorization:\n  credentials: hunter2\n  credentials_file: f",
        "headers: ['Authorization hunter2']",
    ] {
        let err = client_config(text).new_config("").err().unwrap();
        assert_clean(&format!("{err:#}"));
    }
    for text in [
        "bearer_token: SECRET",
        "authorization:\n  credentials: SECRET",
        "basic_auth:\n  username: u\n  password: SECRET",
        "oauth2:\n  client_id: id\n  client_secret: SECRET\n  token_url: http://u:SECRET@t\n  \
         headers: ['A: SECRET']\n  endpoint_params:\n    refresh_token: SECRET\n  proxy_url: http://u:SECRET@p",
        "bearer_token_file: http://u:SECRET@h/f",
    ] {
        let digest = |secret: &str| client_config(&text.replace("SECRET", secret)).new_config("").unwrap().to_string();
        assert_clean(&digest("hunter2"));
        // The digest is the equality key, so a changed secret must change it.
        assert_ne!(digest("hunter2"), digest("hunter3"), "{text}");
    }
    let options = Options { headers: vec!["hunter2".to_owned()], ..Options::default() };
    assert_clean(&format!("{:#}", options.new_config().err().unwrap()));
}

#[test]
fn proxy_url_errors_hide_userinfo() {
    for url in ["bad://u:hunter2@h", "http://u:hunter2@h:port", "http://u:hunter2/x@h", "http://hunter2@h:x"] {
        let err = url.parse::<ProxyUrl>().unwrap_err();
        assert_clean(&format!("{err:#}"));
    }
    assert_clean(&"http://u:hunter2@h".parse::<ProxyUrl>().unwrap().to_string());
    assert_clean(&Url::parse("http://hunter2@h/?password=hunter2").unwrap().redacted());
}

#[test]
fn push_errors_hide_credentials() {
    for url in ["ftp://u:hunter2@h", "http://u:hunter2@", "http://u:hunter2@h:bad"] {
        let err = Pusher::new(url, &PushOptions::default()).err().unwrap();
        assert_clean(&format!("{err:#}"));
    }
    let options = PushOptions { headers: vec!["hunter2".to_owned()], ..PushOptions::default() };
    assert_clean(&format!("{:#}", Pusher::new("http://h", &options).err().unwrap()));
    let pusher = Pusher::new("http://u:hunter2@127.0.0.1:1/?authKey=hunter2", &PushOptions::default()).unwrap();
    let err = pusher.push(|_| {}, std::time::Duration::from_secs(5)).unwrap_err();
    assert_clean(&format!("{err:#}"));
}

#[test]
fn request_uri_masks_ingestion_credentials() {
    // DataDog agents, InfluxDB v1 clients and token authentication.
    for name in ["api_key", "p", "token", "password", "authKey"] {
        let target = format!("/write?db=a&u=admin&{name}=hunter2");
        for method in ["GET", "POST"] {
            let mut r = ServerRequest::new(method, &target).unwrap();
            assert_eq!(get_request_uri(&mut r), format!("/write?db=a&u=admin&{name}=secret"), "{method}");
        }
        let mut r = ServerRequest::new("POST", "/write").unwrap();
        r.headers.set("Content-Type", "application/x-www-form-urlencoded");
        let mut r = r.with_body(format!("{name}=hunter2"));
        assert_eq!(get_request_uri(&mut r), format!("/write?{name}=secret"));
    }
}

#[test]
fn marshaled_config_and_debug_mask_url_credentials_in_file_fields() {
    let url = "http://u:hunter2@h/x?token=hunter2";
    let tls = format!("{{ca_file: '{url}', cert_file: '{url}', key_file: '{url}'}}");
    let auth = format!(
        "authorization: {{credentials_file: '{url}'}}\n\
         basic_auth: {{username_file: '{url}', password_file: '{url}'}}\n\
         bearer_token_file: '{url}'\n\
         oauth2: {{client_id: id, client_secret_file: '{url}', tls_config: {tls}}}\n\
         tls_config: {tls}\n"
    );
    let proxy: String = auth.lines().map(|l| format!("proxy_{l}\n")).collect();
    let config = (client_config(&auth), proxy_config(&proxy));
    let marshaled = marshal(&config.0, &config.1);
    assert_clean(&marshaled);
    assert!(marshaled.contains("bearer_token_file: \"http://xxxxx@h/x?token=secret\""), "{marshaled}");
    assert_clean(&format!("{config:?}"));
}

#[test]
fn common_credential_names_are_masked() {
    let headers = ["X-Access-Key", "Private-Key", "X-Auth", "Authentication", "X-Signature", "Api_Key"];
    let params =
        ["access_key", "api-key", "pass", "private_key", "pwd", "auth", "client-secret", "authorization", "cookie"];
    let headers_text: Vec<String> = headers.iter().map(|h| format!("'{h}: hunter2'")).collect();
    let params_text: Vec<String> = params.iter().map(|p| format!("{p}: hunter2")).collect();
    let config = client_config(&format!(
        "headers: [{}]\noauth2: {{client_id: id, endpoint_params: {{{}}}}}",
        headers_text.join(", "),
        params_text.join(", ")
    ));
    let marshaled = marshal(&config, &ProxyClientConfig::default());
    assert_clean(&marshaled);
    assert_clean(&format!("{config:?}"));
    for name in params {
        let url = format!("http://h/p?{name}=hunter2");
        assert_clean(&esm_runtime::redact::url(&url));
    }
    // Names which only look alike stay readable.
    let kept = ["X-Author: a", "X-Passthrough: b", "Keep-Alive: c", "Monkey: d"];
    let text: Vec<String> = kept.iter().map(|h| format!("'{h}'")).collect();
    let marshaled = marshal(&client_config(&format!("headers: [{}]", text.join(", "))), &ProxyClientConfig::default());
    for header in kept {
        assert!(marshaled.contains(header), "{header} missing in {marshaled}");
    }
}

#[test]
fn oauth2_token_errors_do_not_echo_the_response() {
    use std::io::{Read, Write};

    // An endpoint which reflects the request, as a body or as the error description.
    for (content, params) in [
        ("text/html", "refresh_token: hunter2x"),
        ("application/json", "refresh_token: hunter2x"),
        ("application/json", "resource: 'http://u:hunter2y@h'"),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 4096];
                while !String::from_utf8_lossy(&request).contains("grant_type=") {
                    let n = conn.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8_lossy(&request);
                let form = request.split("\r\n\r\n").nth(1).unwrap_or("");
                let body = match content {
                    "application/json" => format!("{{\"error\":\"bad\",\"error_description\":\"{form}\"}}"),
                    _ => form.to_owned(),
                };
                let _ = write!(
                    conn,
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: {content}\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let config = client_config(&format!(
            "oauth2:\n  client_id: a\n  client_secret: s3cret\n  token_url: http://{address}/\n  \
             endpoint_params: {{{params}}}"
        ));
        let err = config.new_config("").unwrap().get_auth_header().unwrap_err();
        let text = format!("{err:#}");
        assert_clean(&text);
        assert!(text.contains("cannot get OAuth2 token"), "{text}");
    }
}
