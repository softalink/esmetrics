use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use esm_http::promauth::HttpClientConfig;
use esm_http::proxy::ProxyUrl;
use esm_testutil::with_go_timeout;

use super::*;

/// Answers every request with `handler(path)`, which gives the head after `HTTP/1.1 ` and
/// the body.
fn test_server(handler: fn(&str) -> (&'static str, &'static str)) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                while let Ok(n @ 1..) = conn.read(&mut buf) {
                    let request = String::from_utf8_lossy(&buf[..n]);
                    let path = request.split(' ').nth(1).unwrap_or_default();
                    let (head, body) = handler(path);
                    let res = write!(conn, "HTTP/1.1 {head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    if res.is_err() {
                        break;
                    }
                }
            });
        }
    });
    url
}

#[test]
fn new_client_from_config() {
    let f = |handler: fn(&str) -> (&'static str, &'static str), follow_redirects: bool, expected: &str| {
        let url = test_server(handler);
        let config = HttpClientConfig { follow_redirects: Some(follow_redirects), ..HttpClientConfig::default() };
        let client = Client::new("http://0.0.0.0:1234", None, Some(ProxyUrl::default()), None, &config).unwrap();
        let response = client.client.client.get(&url).unwrap();
        let message = String::from_utf8(response.bytes().unwrap()).unwrap();
        assert_eq!(message.trim(), expected);
    };

    // verify enabled redirects
    f(
        |path| match path {
            "/redirected" => ("200 OK", "I'm here to serve you!!!"),
            _ => ("302 Found\r\nLocation: /redirected", "It should follow the redirect."),
        },
        true,
        "I'm here to serve you!!!",
    );

    // Verify disabled redirects
    f(
        |path| match path {
            "/redirected" => ("200 OK", "The redirection was followed."),
            _ => ("302 Found\r\nLocation: /redirected", "I'm before redirect"),
        },
        false,
        "I'm before redirect",
    );
}

#[test]
fn stop_interrupts_a_blocking_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::new(&url, None, None, None, &HttpClientConfig::default()).unwrap();
    std::thread::scope(|s| {
        let request = s.spawn(|| client.get_blocking_api_response("/watch", None));
        let (mut conn, _) = listener.accept().unwrap();
        assert!(conn.read(&mut [0; 4096]).unwrap() > 0);
        client.stop();
        assert!(request.join().unwrap().is_err());
    });
    assert!(client.get_api_response("/x").is_err());
}

#[test]
fn errors_hide_credentials() {
    let url = test_server(|_| ("500 Internal Server Error", "boom"));
    let url = url.replace("http://", "http://user:hunter2@");
    let client = Client::new(&url, None, None, None, &HttpClientConfig::default()).unwrap();
    let err = format!("{:#}", client.get_api_response("/x?token=hunter3").unwrap_err());
    assert!(err.contains("500") && !err.contains("hunter"), "{err}");
}

#[test]
fn join_host_port() {
    let f = |host: &str, port: u16, expected: &str| {
        for _ in 0..5 {
            assert_eq!(super::join_host_port(host, port), expected, "{host:?} {port}");
        }
    };
    f("foo", 123, "foo:123");
    f("1:32::43", 80, "[1:32::43]:80");
}

fn check_sanitize_label_name() {
    let f = |name: &str, expected: &str| {
        for _ in 0..5 {
            assert_eq!(sanitize_label_name(name), expected, "{name:?}");
        }
    };
    f("", "");
    f("foo", "foo");
    f("foo-bar/baz", "foo_bar_baz");
}

#[test]
fn sanitize_label_name_serial() {
    check_sanitize_label_name();
}

#[test]
fn sanitize_label_name_parallel() {
    with_go_timeout(Duration::from_secs(5), || {
        std::thread::scope(|s| {
            for _ in 0..5 {
                s.spawn(check_sanitize_label_name);
            }
        });
    });
}

#[test]
fn is_ipv6_host() {
    assert!(!super::is_ipv6_host("foo"));
    assert!(super::is_ipv6_host("1:32::43"));
}

#[test]
fn escape_ipv6_host() {
    assert_eq!(super::escape_ipv6_host("1:32::43"), "[1:32::43]");
}

#[test]
fn errors_do_not_echo_the_response_body() {
    let url = test_server(|_| ("500 Internal Server Error", "S3CRET_BODY"));
    let client = Client::new(&url, None, None, None, &HttpClientConfig::default()).unwrap();
    let err = format!("{:#}", client.get_api_response("/x").unwrap_err());
    assert!(err.contains("500") && !err.contains("S3CRET_BODY"), "{err}");
    assert!(err.contains("response body: 11 bytes"), "{err}");
}
