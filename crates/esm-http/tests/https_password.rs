//! `https://` password sources, which `esm_runtime::fscore` reads through esm-http's client.
//!
//! One test per binary: it trusts the test CA through `SSL_CERT_FILE`, which is process-wide.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use esm_runtime::flagutil::{FlagValue, Password};
use esm_runtime::fscore;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

fn path(name: &str) -> String {
    format!("{}/testdata/tls/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// Serves `responses` over TLS, one per connection, and returns the request heads.
fn serve_tls(responses: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let pem = |name: &str| std::fs::read(path(name)).unwrap();
    let certs: Vec<CertificateDer> =
        rustls_pemfile::certs(&mut pem("server.pem").as_slice()).collect::<Result<_, _>>().unwrap();
    let key: PrivateKeyDer = rustls_pemfile::private_key(&mut pem("server.key").as_slice()).unwrap().unwrap();
    let config = rustls::ServerConfig::builder_with_provider(esm_http::tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        responses
            .iter()
            .map(|response| {
                let (conn, _) = listener.accept().unwrap();
                let session = rustls::ServerConnection::new(Arc::clone(&config)).unwrap();
                let mut conn = rustls::StreamOwned::new(session, conn);
                let mut request = Vec::new();
                let mut buf = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    let n = conn.read(&mut buf).unwrap();
                    assert!(n > 0, "short request");
                    request.extend_from_slice(&buf[..n]);
                }
                conn.write_all(response.as_bytes()).unwrap();
                conn.conn.send_close_notify();
                conn.flush().unwrap();
                String::from_utf8_lossy(&request).into_owned()
            })
            .collect()
    });
    (address, server)
}

fn ok(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[test]
fn https_password_sources() {
    // SAFETY: the only test of this binary, before it starts any thread.
    unsafe { std::env::set_var("SSL_CERT_FILE", path("ca.pem")) };
    // Keeps the linker from dropping esm-http, and with it the fetcher.
    let _ = esm_http::client::default_transport();

    let (tls, server) = serve_tls(vec![
        ok("s3cr3t \n"),
        ok("redirected"),
        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
    ]);

    let password = Password::parse(&format!("https://u:p@{tls}/secret")).unwrap();
    assert_eq!(password.get_password(), "s3cr3t");

    // An http url which redirects to https.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let http = listener.local_addr().unwrap().to_string();
    let location = format!("https://{tls}/moved");
    let redirect = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.read(&mut [0; 1024]).unwrap();
        write!(conn, "HTTP/1.0 302 Found\r\nLocation: {location}\r\n\r\n").unwrap();
    });
    assert_eq!(fscore::read_file_or_http(&format!("http://{http}/p")).unwrap(), b"redirected");
    redirect.join().unwrap();

    let err = fscore::read_file_or_http(&format!("https://u:hunter2@{tls}/no")).unwrap_err();
    let err = format!("{err:#}");
    assert!(err.contains("403") && !err.contains("hunter2"), "{err}");

    let requests = server.join().unwrap();
    assert!(requests[0].starts_with("GET /secret HTTP/1.1\r\n"), "{requests:?}");
    assert!(requests[0].contains("Authorization: Basic dTpw\r\n"), "{requests:?}");
    assert!(requests[1].starts_with("GET /moved HTTP/1.1\r\n"), "{requests:?}");
}
