//! The server with `-tls`, in its own binary because flags are process-wide.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use esm_http::client::{Client, Request, Transport};
use esm_http::httpserver::{self, ServeOptions};
use esm_http::tls::{CertPool, TlsConfig};

#[test]
fn serves_https() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tls");
    let flags = ["-tls".to_owned(), format!("-tlsCertFile={dir}/server.pem"), format!("-tlsKeyFile={dir}/server.key")];
    esm_runtime::envflag::parse_flags(flags).unwrap();
    let handler = httpserver::handler(|w, r| {
        let mut body = Vec::new();
        r.body.read_to_end(&mut body).unwrap();
        w.write_all(&body).unwrap();
        true
    });
    let addrs = ["127.0.0.1:0".to_owned()];
    httpserver::serve(&addrs, handler, ServeOptions::default());
    let url = format!("https://{}/echo", httpserver::local_addr(&addrs[0]).unwrap());

    let mut tls = TlsConfig::default();
    tls.root_cas = CertPool::from_pem(&std::fs::read(format!("{dir}/ca.pem")).unwrap()).map(Arc::new);
    let mut transport = Transport::default();
    transport.tls = Arc::new(tls);
    let client = Client::new(Arc::new(transport));
    // Bodies larger than the TLS and chunk buffers, twice over one connection.
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    for _ in 0..2 {
        let request = Request::new("POST", &url).unwrap().with_body(body.clone());
        let response = client.send(request).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.bytes().unwrap(), body);
    }
    let addr = httpserver::local_addr(&addrs[0]).unwrap();
    let mut tls = TlsConfig::default();
    tls.root_cas = CertPool::from_pem(&std::fs::read(format!("{dir}/ca.pem")).unwrap()).map(Arc::new);
    sends_close_notify(&tls, addr);
    bounds_the_whole_handshake(addr);
    httpserver::stop(&addrs).unwrap();
}

/// A body delimited by the end of the connection must end with `close_notify`.
fn sends_close_notify(tls: &TlsConfig, addr: std::net::SocketAddr) {
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let conn = rustls::ClientConnection::new(tls.client_config().unwrap(), name).unwrap();
    let sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut stream = rustls::StreamOwned::new(conn, sock);
    stream.write_all(b"GET /health HTTP/1.0\r\nHost: x\r\n\r\n").unwrap();
    let mut response = Vec::new();
    // Plain rustls reports `UnexpectedEof` if the alert is missing.
    stream.read_to_end(&mut response).unwrap();
    assert!(response.ends_with(b"OK"), "{}", String::from_utf8_lossy(&response));
}

/// A client which drips its ClientHello doesn't keep the connection for ever.
fn bounds_the_whole_handshake(addr: std::net::SocketAddr) {
    let mut sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_millis(900))).unwrap();
    // The header of a handshake record of 200 bytes, then its contents.
    let hello = [&[0x16, 0x03, 0x01, 0x00, 0xc8, 0x01, 0x00, 0x00, 0xc4][..], &[0; 20]].concat();
    let start = Instant::now();
    for byte in hello {
        if sock.write_all(&[byte]).is_err() {
            break;
        }
        match sock.read(&mut [0; 64]) {
            Ok(0) => break,
            Err(e) if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => break,
            _ => {}
        }
    }
    let elapsed = start.elapsed();
    assert!(elapsed > Duration::from_secs(4) && elapsed < Duration::from_secs(8), "{elapsed:?}");
}
