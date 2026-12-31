//! What Go's `net/http` does for proxied requests: streaming, cancellation and load balancing over real connections.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use esm_http::httpserver;

use super::super::metrics::CLIENT_CANCELED_REQUESTS;
use super::*;

/// Serves a gateway with `config` on `ip`, which must be used by a single test.
fn with_server(ip: &str, options: Options, config: &str, f: impl FnOnce(std::net::SocketAddr)) {
    let gateway = gateway_with(options, config);
    let addrs = [format!("{ip}:0")];
    let handler = httpserver::handler(move |w, r| gateway.handle_with_internal_routes(w, r));
    httpserver::serve(&addrs, handler, httpserver::ServeOptions::default());
    f(httpserver::local_addr(&addrs[0]).unwrap());
    httpserver::stop(&addrs).unwrap();
}

fn exchange(addr: std::net::SocketAddr, request: &str) -> String {
    let mut conn = TcpStream::connect(addr).unwrap();
    conn.write_all(request.as_bytes()).unwrap();
    let mut out = String::new();
    conn.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn streams_large_bodies_in_both_directions() {
    let backend = Backend::start(|r| BackendResponse::text(String::from_utf8(r.body.clone()).unwrap()));
    let config = format!("unauthorized_user:\n  url_prefix: {}", backend.url());
    with_server("127.0.1.1", options(), &config, |addr| {
        let body = "0123456789".repeat(100_000);
        let len = body.len();
        let response = exchange(
            addr,
            &format!("POST /x HTTP/1.1\r\nHost: a\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n{body}"),
        );
        assert!(response.contains(&format!("Content-Length: {len}\r\n")), "{}", &response[..300]);
        assert!(response.ends_with(&body));
        let response = exchange(
            addr,
            &format!(
                "POST /x HTTP/1.1\r\nHost: a\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{len:x}\r\n{body}\r\n0\r\n\r\n"
            ),
        );
        assert!(response.ends_with(&body));
    });
}

/// Sends the start of a response, and returns once the proxy closes the connection.
fn endless_backend() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let mut conn = BufReader::new(listener.accept().unwrap().0);
        let mut line = String::new();
        while conn.read_line(&mut line).unwrap() > 2 {
            line.clear();
        }
        conn.get_mut().write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nfirst\r\n").unwrap();
        // The end of the stream.
        assert_eq!(conn.read(&mut [0]).unwrap_or(0), 0);
    });
    (url, thread)
}

#[test]
fn cancels_backend_requests_of_gone_clients() {
    let (url, backend) = endless_backend();
    let config = format!("unauthorized_user:\n  url_prefix: {url}");
    with_server("127.0.1.2", options(), &config, |addr| {
        let canceled = CLIENT_CANCELED_REQUESTS.get();
        let mut conn = TcpStream::connect(addr).unwrap();
        conn.write_all(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n").unwrap();
        // The first part arrives although the response isn't finished.
        let mut got = Vec::new();
        while !got.ends_with(b"first\r\n") {
            let mut buf = [0; 1024];
            let n = conn.read(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
        }
        drop(conn);
        backend.join().unwrap();
        let start = Instant::now();
        while CLIENT_CANCELED_REQUESTS.get() == canceled && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(CLIENT_CANCELED_REQUESTS.get() > canceled);
    });
}

#[test]
fn rejects_slow_clients_and_too_many_requests() {
    let backend = Backend::start(|_| BackendResponse::status(200));
    let (busy_url, busy_backend) = endless_backend();
    let config = format!(
        "
unauthorized_user:
  max_concurrent_requests: 1
  url_map:
  - src_paths: [/busy]
    url_prefix: {busy_url}
  url_prefix: {}
",
        backend.url()
    );
    let options = Options { max_queue_duration: Duration::from_millis(200), ..options() };
    with_server("127.0.1.3", options, &config, |addr| {
        // The client gets the response although it doesn't send the body.
        let response = exchange(addr, "POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\n\r\nab");
        assert!(response.starts_with("HTTP/1.1 408 Request Timeout\r\n"), "{response}");
        assert!(response.ends_with("reject request from the user unauthorized because the request body couldn't be read in -maxQueueDuration=200ms; read 2 bytes in 0s\n"), "{response}");

        let mut busy = TcpStream::connect(addr).unwrap();
        busy.write_all(b"GET /busy HTTP/1.1\r\nHost: a\r\n\r\n").unwrap();
        busy.read_exact(&mut [0; 20]).unwrap();
        let response = exchange(addr, "GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n");
        assert!(response.starts_with("HTTP/1.1 429 Too Many Requests\r\n"), "{response}");
        assert!(response.contains("\r\nRetry-After: 10\r\n"), "{response}");
        drop(busy);
        busy_backend.join().unwrap();
    });
}

#[test]
fn takes_broken_backends_out_until_they_are_reachable() {
    // Reserves a port nobody listens on.
    let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let healthy = Backend::start({
        let requests = Arc::clone(&requests);
        move |_| {
            requests.fetch_add(1, Ordering::SeqCst);
            BackendResponse::text("healthy")
        }
    });
    let gateway = gateway(&format!(
        "
unauthorized_user:
  load_balancing_policy: first_available
  url_prefix: ['http://{addr}', '{}']
",
        healthy.url()
    ));
    let get = || serve(&gateway, &mut Request::new("GET", "http://a/").unwrap());
    for _ in 0..3 {
        assert_eq!(get(), "statusCode=200\nhealthy");
    }
    let user = gateway.state().ac.unauthorized_user.clone().unwrap();
    // Only the first request tried the broken backend.
    assert_eq!((user.backend_requests.get(), user.backend_errors.get()), (4, 1));

    // It is used again after a health check, which runs every -failTimeout=3s.
    let _recovered = Backend::on(TcpListener::bind(addr).unwrap(), |_| BackendResponse::text("recovered"));
    let start = Instant::now();
    while get() != "statusCode=200\nrecovered" {
        assert!(start.elapsed() < Duration::from_secs(30), "the backend didn't recover");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Clients can send any bytes, and a panic would abort the process.
#[test]
fn survives_malformed_credentials() {
    let options = Options { log_invalid_auth_tokens: true, ..options() };
    let gateway = gateway_with(options, "users: [{jwt: {skip_verify: true}, url_prefix: 'http://a'}]");
    for value in
        ["Basi\u{e9} x", "Bearer\u{e9}a.b.c", "Bearer \u{e9}.\u{e9}.\u{e9}", "Basic", "Token ", "\u{e9}", "Bearer .."]
    {
        let mut r = Request::new("GET", "http://a/x").unwrap().with_header("Authorization", value);
        assert!(serve(&gateway, &mut r).starts_with("statusCode=401\n"), "{value}");
    }
    let mut r = Request::new("GET", "http://a/x").unwrap();
    r.headers.add_bytes("Authorization", b"Basi\xff\xfe x");
    assert_eq!(
        serve(&gateway, &mut r),
        "statusCode=401\ncannot authorize request with auth tokens [\"http_auth:xxxxx\"]\n"
    );
}

/// The dump holds everything but credentials.
#[test]
fn masks_credentials_in_errors() {
    let gateway = gateway(
        "
unauthorized_user:
  dump_request_on_errors: true
  url_map:
  - src_paths: [/foo]
    url_prefix: http://a
",
    );
    let r = Request::new("GET", "http://u:hunter2@a/x?token=hunter2&b=c").unwrap();
    let mut r = r.with_header("Authorization", "Bearer hunter2").with_header("Cookie", "hunter2").with_header("X", "y");
    let response = serve(&gateway, &mut r);
    assert!(!response.contains("hunter2"), "{response}");
    assert!(response.contains("X: y") && response.contains("b=c"), "{response}");
}

/// The backend URL in errors and logs holds what the client sent, also inside of `request_path`.
#[test]
fn masks_credentials_in_backend_urls() {
    let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let config = format!(
        "
users:
- username: default
  url_map: [{{src_paths: [/x], url_prefix: 'http://{addr}'}}]
  default_url: http://{addr}/default
- username: plain
  url_prefix: http://{addr}
"
    );
    let gateway = gateway(&config);
    let log = CapturedLog::start();
    for user in ["default", "plain"] {
        // Bodies above -maxRequestBodySizeToRetry can't be retried, so the client gets the error.
        for len in [1, 20_000] {
            let url = "http://u:s3cr3t@a/query?authKey=s3cr3t&u=me&p=s3cr3t&b=c";
            let r = Request::new("POST", url).unwrap().with_body("x".repeat(len));
            // The credentials of the user aren't the ones of the URL.
            let mut r =
                r.with_header("Authorization", &super::super::config::basic_auth_token(user, "")["http_auth:".len()..]);
            let response = serve(&gateway, &mut r);
            assert!(!response.contains("s3cr3t"), "{response}");
            assert_eq!(response.contains("cannot proxy the request to"), len > 1, "{response}");
        }
    }
    let log = log.text();
    assert!(log.contains("retrying the request at another backend") && log.contains("request_path="), "{log}");
    assert!(!log.contains("s3cr3t"), "{log}");
}

/// `-httpAuthHeader` tells which headers hold credentials.
#[test]
fn masks_custom_auth_headers() {
    let options = Options { auth_headers: vec!["X-Login".to_owned()], ..options() };
    let config = "
unauthorized_user:
  dump_request_on_errors: true
  access_log: {headers: [x-login, referer]}
  url_map:
  - src_paths: [/foo]
    url_prefix: http://a
";
    let gateway = gateway_with(options, config);
    let log = CapturedLog::start();
    let r = Request::new("GET", "http://a/x?p=s3cr3t").unwrap();
    let r = r.with_header("X-Login", "Bearer s3cr3t").with_header("Referer", "http://a/query?u=foo&p=s3cr3t");
    let response = serve(&gateway, &mut { r });
    let r = Request::new("GET", "http://a/x").unwrap();
    serve(&gateway, &mut r.with_header("Referer", "//foo:s3cr3t@a/query"));
    let log = log.text();
    assert!(log.contains("referer=\"http://a/query?u=foo&p=secret\""), "{log}");
    assert!(log.contains("referer=\"//xxxxx@a/query\""), "{log}");
    assert!(response.contains("X-Login: xxxxx"), "{response}");
    assert!(!response.contains("s3cr3t"), "{response}");
    assert!(log.contains("headers.x-login=\"xxxxx\"") && !log.contains("s3cr3t"), "{log}");
}

/// As in Go, only the client limits how long a login waits for other requests.
#[test]
fn sso_start_waits_for_other_requests() {
    let options = Options { max_concurrent_requests: 1, max_queue_duration: Duration::from_millis(50), ..options() };
    let gateway = gateway_with(options, "unauthorized_user: {url_prefix: 'http://a'}");
    let r = Request::new("GET", "http://a/_vmauth/sso/start").unwrap();
    std::thread::scope(|s| {
        let permit = gateway.begin_concurrency_limit(&gateway.context(&r)).unwrap();
        let login = s.spawn(|| serve(&gateway, &mut Request::new("GET", "http://a/_vmauth/sso/start").unwrap()));
        std::thread::sleep(Duration::from_millis(400));
        drop(permit);
        let response = login.join().unwrap();
        assert!(response.starts_with("statusCode=401\n"), "{response}");
    });
}

/// Stopping doesn't wait for the dial of a health check, so an unreachable backend can't delay a reload.
#[test]
fn stops_health_checks_at_once() {
    // A full queue of connections makes further dials hang.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut queue = Vec::new();
    while let Ok(conn) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        queue.push(conn);
    }
    let up = super::super::url_prefix::UrlPrefix::new(&[&format!("http://{addr}")]).unwrap();
    up.backend_url().unwrap().set_broken();
    // The dial starts after -failTimeout=3s and lasts for a second.
    std::thread::sleep(Duration::from_millis(3200));
    let start = Instant::now();
    up.stop_health_checks();
    assert!(start.elapsed() < Duration::from_millis(400), "{:?}", start.elapsed());
}
