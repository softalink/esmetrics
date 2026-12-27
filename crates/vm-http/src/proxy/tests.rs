use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use super::*;
use crate::promauth::yaml;

/// Parses a YAML scalar into a proxy URL, like `yaml.Unmarshal`.
fn unmarshal(src: &str) -> Result<ProxyUrl> {
    yaml::string(&yaml::parse(src)?, "proxy_url")?.parse()
}

#[test]
fn url_parse_success() {
    let f = |src: &str| unmarshal(src).unwrap();
    f("http://some-url/path");
    f("https://some-url/path");
    f("socks5://some-url/path");
    f("tls+socks5://some-sock-path");
}

#[test]
fn parse_fail() {
    let f = |src: &str| assert!(unmarshal(src).is_err(), "want error for url: {src}");
    f("bad-scheme://my-url");
    f("unix://my-socket.sock");
    f("http://some-url:bad-port");
}

fn read_until(conn: &mut impl Read, end: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut byte = [0];
    while !data.ends_with(end) {
        conn.read_exact(&mut byte).unwrap();
        data.push(byte[0]);
    }
    data
}

#[test]
fn dials_through_proxies() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        // HTTP CONNECT
        let (mut conn, _) = listener.accept().unwrap();
        let request = String::from_utf8(read_until(&mut conn, b"\r\n\r\n")).unwrap();
        conn.write_all(b"HTTP/1.1 200 Connection established\r\n\r\nhello").unwrap();
        // SOCKS5 with a password
        let (mut socks, _) = listener.accept().unwrap();
        let mut greeting = [0; 4];
        socks.read_exact(&mut greeting).unwrap();
        socks.write_all(&[5, 2]).unwrap();
        let mut auth = [0; 5];
        socks.read_exact(&mut auth).unwrap();
        socks.write_all(&[1, 0]).unwrap();
        let mut connect = [0; 4 + 1 + 6 + 2];
        socks.read_exact(&mut connect).unwrap();
        socks.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80]).unwrap();
        socks.write_all(b"hello").unwrap();
        (request, auth, connect)
    });
    for scheme in ["http", "socks5"] {
        let proxy: ProxyUrl = format!("{scheme}://u:p@{address}").parse().unwrap();
        let dial = proxy.new_dial_func(None).unwrap();
        let mut conn = dial("target:80", Duration::from_secs(5)).unwrap();
        let mut data = [0; 5];
        conn.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"hello", "{scheme}");
    }
    let (request, auth, connect) = server.join().unwrap();
    assert!(request.starts_with("CONNECT target:80 HTTP/1.1\r\n"), "{request}");
    assert!(request.contains("Proxy-Authorization: Basic dTpw\r\n"), "{request}");
    assert_eq!(&auth, b"\x01\x01u\x01p");
    assert_eq!(&connect, b"\x05\x01\x00\x03\x06target\x00\x50");
}

/// Neither replaces the destination of a tunnel, and a second `Host` header would be ambiguous.
#[test]
fn connect_requests_have_one_host() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy: ProxyUrl = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let request = String::from_utf8(read_until(&mut conn, b"\r\n\r\n")).unwrap();
        conn.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        request
    });
    let headers = vec!["Host: proxy.invalid".to_owned(), "X-Token: T".to_owned()];
    let ac = crate::promauth::Options { headers, ..Default::default() }.new_config().unwrap();
    proxy.new_dial_func(Some(Arc::new(ac))).unwrap()("target:80", Duration::from_secs(5)).unwrap();
    assert_eq!(server.join().unwrap(), "CONNECT target:80 HTTP/1.1\r\nHost: target:80\r\nX-Token: T\r\n\r\n");
}
