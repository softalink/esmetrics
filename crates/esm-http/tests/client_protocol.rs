//! The client against odd and hostile servers, compared with Go's `net/http`.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use esm_http::client::{Client, Proxy, Request, Transport};
use esm_http::netutil::tls::get_server_tls_config;
use esm_http::tls::{CertPool, TlsConfig};

/// Runs `serve` on the first connection, after the request has arrived.
fn server(serve: impl FnOnce(TcpStream) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.read(&mut [0; 4096]);
        serve(conn);
    });
    url
}

/// Sends the request on another thread, so that a hang fails the test instead of blocking it.
fn get(client: Client, url: String) -> Result<(u16, Vec<u8>), String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = client.get(&url).map_err(|e| format!("{e:#}")).and_then(|r| {
            let status = r.status;
            r.bytes().map(|b| (status, b)).map_err(|e| e.to_string())
        });
        let _ = tx.send(result);
    });
    rx.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| Err("test: the client hangs".to_owned()))
}

fn client(tls: TlsConfig) -> Client {
    let mut transport = Transport::default();
    transport.proxy = Proxy::None;
    transport.tls = Arc::new(tls);
    Client::new(Arc::new(transport))
}

#[test]
fn gives_up_on_a_silent_tls_peer() {
    // Accepted by the kernel, never answered.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let tls_url = format!("https://{}/", listener.local_addr().unwrap());
    let start = Instant::now();
    let err = get(client(TlsConfig::default()), tls_url).unwrap_err();
    assert!(err.contains("net/http: TLS handshake timeout"), "{err}");
    assert!(start.elapsed() >= Duration::from_secs(9), "{:?}", start.elapsed());
    drop(listener);
}

/// As in Go, a zero timeout means that only the deadline of the request counts.
#[test]
fn tls_handshake_without_a_timeout_of_its_own() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let tls_url = format!("https://{}/", listener.local_addr().unwrap());
    let mut transport = Transport::default();
    transport.proxy = Proxy::None;
    transport.tls_handshake_timeout = Duration::ZERO;
    let mut client = Client::new(Arc::new(transport));
    client.timeout = Some(Duration::from_millis(300));
    let start = Instant::now();
    let err = get(client, tls_url).unwrap_err();
    assert!(err.contains("context deadline exceeded"), "{err}");
    assert!(start.elapsed() >= Duration::from_millis(300), "{:?}", start.elapsed());
    drop(listener);
}

#[test]
fn caps_interim_responses() {
    let url = server(|mut conn| {
        let block = "HTTP/1.1 100 Continue\r\n\r\n".repeat(1000);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) && conn.write_all(block.as_bytes()).is_ok() {}
    });
    let start = Instant::now();
    let err = get(client(TlsConfig::default()), url).unwrap_err();
    assert!(err.contains("server response headers exceeded 10485760 bytes"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
}

#[test]
fn parses_a_huge_header_in_linear_time() {
    let url = server(|mut conn| {
        let head = format!("HTTP/1.1 200 OK\r\nX: {}\r\nContent-Length: 2\r\n\r\nok", "a".repeat(9_900_000));
        let _ = conn.write_all(head.as_bytes());
    });
    let start = Instant::now();
    assert_eq!(get(client(TlsConfig::default()), url).unwrap(), (200, b"ok".to_vec()));
    // Parsing the head again after every read takes seconds.
    assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
}

#[test]
fn frames_responses_like_go() {
    let f = |head: &str, want: Result<&str, &str>| {
        let response = format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\nhello");
        let url = server(move |mut conn| {
            let _ = conn.write_all(response.as_bytes());
        });
        let got = get(client(TlsConfig::default()), url);
        match (got, want) {
            (Ok((200, body)), Ok(want)) => assert_eq!(body, want.as_bytes(), "{head}"),
            (Err(err), Err(want)) => assert!(err.contains(want), "{head}: {err}"),
            (got, _) => panic!("{head}: {got:?}"),
        }
    };
    f("Content-Length: 5", Ok("hello"));
    f("Content-Length: 5\r\nContent-Length: 5", Ok("hello"));
    f("Content-Length: 5\r\nContent-Length: 3", Err("cannot contain multiple Content-Length headers"));
    f("Content-Length: +5", Err("bad Content-Length"));
    f("Content-Length: ", Err("invalid empty Content-Length"));
    f("Transfer-Encoding: foo", Err("unsupported transfer encoding: \"foo\""));
    f("Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked", Err("too many transfer encodings"));
    f("Transfer-Encoding: gzip, chunked", Err("unsupported transfer encoding"));
}

/// An HTTPS server answering one request with the certificate `name`.
fn https_server(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tls");
    let config = get_server_tls_config(&format!("{dir}/{name}.pem"), &format!("{dir}/{name}.key"), "", &[]).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), conn);
        if tls.read(&mut [0; 4096]).is_ok() {
            let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            let _ = tls.flush();
        }
    });
    url
}

fn trusting(name: &str) -> TlsConfig {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tls");
    let mut tls = TlsConfig::default();
    tls.root_cas = CertPool::from_pem(&std::fs::read(format!("{dir}/{name}.pem")).unwrap()).map(Arc::new);
    tls
}

#[test]
fn accepts_a_pinned_self_signed_ca_certificate() {
    // What `openssl req -x509` produces: the server certificate is a CA and its own root.
    let ok = get(client(trusting("selfsigned")), https_server("selfsigned"));
    assert_eq!(ok, Ok((200, b"ok".to_vec())));

    let err = get(client(trusting("ca")), https_server("selfsigned")).unwrap_err();
    assert!(err.contains("invalid peer certificate"), "{err}");
    let err = get(client(trusting("selfsigned_expired")), https_server("selfsigned_expired")).unwrap_err();
    assert!(err.contains("expired") || err.contains("Expired"), "{err}");
    let mut wrong_name = trusting("selfsigned");
    wrong_name.server_name = "other.example".to_owned();
    let err = get(client(wrong_name), https_server("selfsigned")).unwrap_err();
    assert!(err.contains("not valid for name"), "{err}");
}

/// As Go does. Only the servers are stricter.
#[test]
fn accepts_trailers_with_a_bare_lf_in_responses() {
    for trailers in ["T: 1\r\n\r\n", "T: 1\n\r\n\r\n", "T: 1\nU: 2\r\n\r\n", "T: 1\n\n\r\n\r\n"] {
        let url = server(move |mut conn| {
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            let _ = conn.write_all(format!("{head}5\r\nhello\r\n0\r\n{trailers}").as_bytes());
        });
        assert_eq!(get(client(TlsConfig::default()), url).unwrap(), (200, b"hello".to_vec()), "{trailers:?}");
    }
}

/// Answers the first request of each connection with the next one of `responses`, each in one write. The connections
/// stay open.
fn server_of(responses: Vec<&'static [u8]>, tls: Option<&str>) -> String {
    let config = tls.map(|name| {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tls");
        get_server_tls_config(&format!("{dir}/{name}.pem"), &format!("{dir}/{name}.key"), "", &[]).unwrap()
    });
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let url = format!("{scheme}://{}/", listener.local_addr().unwrap());
    thread::spawn(move || {
        let mut open: Vec<Box<dyn Read>> = Vec::new();
        for response in responses {
            let (mut conn, _) = listener.accept().unwrap();
            if let Some(config) = &config {
                let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config.clone()).unwrap(), conn);
                let _ = tls.read(&mut [0; 4096]).unwrap();
                tls.write_all(response).unwrap();
                open.push(Box::new(tls));
            } else {
                let _ = conn.read(&mut [0; 4096]).unwrap();
                conn.write_all(response).unwrap();
                open.push(Box::new(conn));
            }
        }
        thread::sleep(Duration::from_secs(10));
    });
    url
}

/// Whatever follows a response must not become the response to the next request, which may come from another
/// client of a proxy.
#[test]
fn drops_connections_with_unexpected_data() {
    // The body is longer than the read buffer, so the rest stays in the TLS layer.
    let mut first = b"HTTP/1.1 200 OK\r\nContent-Length: 8000\r\n\r\n".to_vec();
    first.resize(first.len() + 8000, b'a');
    first.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil");
    let first: &'static [u8] = first.leak();
    let switching = b"HTTP/1.1 101 Switching Protocols\r\n\r\n";
    let good = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ngood";
    for (first, tls) in [(first, Some("selfsigned")), (first, None), (&switching[..], None)] {
        let client = client(trusting("selfsigned"));
        let url = server_of(vec![first, good], tls);
        let _ = client.get(&url).unwrap().bytes().unwrap();
        assert_eq!(client.get(&url).unwrap().bytes().unwrap(), b"good", "TLS: {tls:?}");
    }
}

/// As in Go, `Transfer-Encoding` wins, so that a proxy doesn't announce the wrong length.
#[test]
fn chunked_responses_have_no_content_length() {
    let url = server(|mut conn| {
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n";
        let _ = conn.write_all(format!("{head}5\r\nhello\r\n0\r\n\r\n").as_bytes());
    });
    let response = client(TlsConfig::default()).get(&url).unwrap();
    assert_eq!(response.headers.get("Content-Length"), None);
    assert_eq!(response.bytes().unwrap(), b"hello");
}

/// A server which doesn't respond in time must not get the request once more on every idle connection.
#[test]
fn timeouts_are_not_retried() {
    const IDLE_CONNS: usize = 3;
    for has_deadline in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (requests, seen) = mpsc::channel();
        thread::spawn(move || {
            for conn in listener.incoming() {
                let (mut conn, requests) = (conn.unwrap(), requests.clone());
                // Answers only the first request of a connection, after all the connections were opened.
                thread::spawn(move || {
                    let _ = conn.read(&mut [0; 4096]);
                    thread::sleep(Duration::from_millis(200));
                    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    while conn.read(&mut [0; 4096]).is_ok_and(|n| n > 0) {
                        let _ = requests.send(());
                    }
                });
            }
        });
        let mut transport = Transport::default();
        transport.proxy = Proxy::None;
        transport.max_idle_conns_per_host = IDLE_CONNS;
        transport.response_header_timeout = (!has_deadline).then_some(Duration::from_millis(500));
        let mut client = Client::new(Arc::new(transport));
        thread::scope(|s| (0..IDLE_CONNS).for_each(|_| drop(s.spawn(|| client.get(&url).unwrap()))));

        client.timeout = has_deadline.then_some(Duration::from_millis(500));
        let err = format!("{:#}", client.get(&url).unwrap_err());
        let want = if has_deadline { "context deadline exceeded" } else { "timeout awaiting response headers" };
        assert!(err.ends_with(want), "{err}");
        assert_eq!(seen.try_iter().count(), 1);
    }
}

/// The TLS layer reads more than the client asks for, so the socket doesn't tell whether there is more to read.
#[test]
fn uploads_over_tls_notice_early_responses() {
    use esm_http::client::{BodyStream, Request};

    let upload = |url: &str, len: usize, deadline: Option<Duration>| {
        let mut request = Request::new("POST", url).unwrap();
        request.body_stream = Some(BodyStream::new(std::io::repeat(b'x').take(len as u64), Some(len as u64)));
        request.deadline = deadline.map(|d| Instant::now() + d);
        let (tx, rx) = mpsc::channel();
        let client = client(trusting("selfsigned"));
        thread::spawn(move || tx.send(client.send(request).map(|r| r.status).map_err(|e| format!("{e:#}"))));
        rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err("test: the client hangs".to_owned()))
    };
    // The server doesn't read the body. The head is longer than the read buffer in one case.
    for padding in [100, 6000] {
        let response = format!("HTTP/1.1 413 X\r\nX: {}\r\nContent-Length: 0\r\n\r\n", "a".repeat(padding));
        let url = server_of(vec![response.into_bytes().leak()], Some("selfsigned"));
        assert_eq!(upload(&url, 64 << 20, None), Ok(413), "{padding}");
    }
    // The session tickets of the server aren't a response, for which a request with a deadline would wait.
    let url = https_server("selfsigned");
    assert_eq!(upload(&url, 1000, Some(Duration::from_secs(5))), Ok(200));
}

/// As in Go, such a request isn't sent at all. The value isn't shown, since it may be a secret.
#[test]
fn refuses_control_characters_in_header_values() {
    for (value, is_valid) in
        [("a\tb c\u{e9}", true), ("", true), ("s3cret\r\nX: y", false), ("s3cret\0", false), ("\x7f", false)]
    {
        let url = server(|mut conn| {
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        });
        let mut request = Request::new("GET", &url).unwrap();
        request.headers.set("X-Claim", value);
        let result = client(TlsConfig::default()).send(request).map(|r| r.status).map_err(|e| format!("{e:#}"));
        if is_valid {
            assert_eq!(result, Ok(200), "{value:?}");
        } else {
            let error = result.unwrap_err();
            assert!(error.ends_with("net/http: invalid header field value for \"X-Claim\""), "{error}");
        }
    }
}
