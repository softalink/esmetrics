//! What a reverse proxy needs from the client and the server.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use esm_http::client::{BodyStream, Request, RoundTripper, Transport};
use esm_http::{Canceler, httpserver};

/// Accepts one connection and passes the request head, without the body, to `serve`.
fn backend(
    serve: impl FnOnce(Vec<String>, BufReader<TcpStream>) + Send + 'static,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let mut conn = BufReader::new(listener.accept().unwrap().0);
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            conn.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            head.push(line.trim().to_owned());
        }
        serve(head, conn);
    });
    (url, thread)
}

fn upload(url: &str, body: Vec<u8>, length: Option<u64>) -> Request {
    let mut request = Request::new("POST", url).unwrap();
    request.body_stream = Some(BodyStream::new(io::Cursor::new(body), length));
    request
}

#[test]
fn streams_request_bodies() {
    let body = vec![b'x'; 100_000];
    let (url, thread) = backend(|head, mut conn| {
        assert!(head.contains(&"Content-Length: 100000".to_owned()), "{head:?}");
        let mut got = vec![0; 100_000];
        conn.read_exact(&mut got).unwrap();
        assert!(got.iter().all(|&b| b == b'x'));
        conn.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
    });
    let response = Transport::default().round_trip(&upload(&url, body, Some(100_000))).unwrap();
    assert_eq!(response.bytes().unwrap(), b"ok");
    thread.join().unwrap();

    let (url, thread) = backend(|head, mut conn| {
        assert!(head.contains(&"Transfer-Encoding: chunked".to_owned()), "{head:?}");
        let mut got = [0; 13];
        conn.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"3\r\nabc\r\n0\r\n\r\n");
        conn.get_mut().write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
    });
    let response = Transport::default().round_trip(&upload(&url, b"abc".to_vec(), None)).unwrap();
    assert_eq!(response.status, 204);
    thread.join().unwrap();
}

#[test]
fn rejects_bodies_of_the_wrong_length() {
    for length in [2, 4] {
        let (url, thread) = backend(|_, _| {});
        let err = Transport::default().round_trip(&upload(&url, b"abc".to_vec(), Some(length))).unwrap_err();
        assert!(err.to_string().contains("the length of the request body differs"), "{err:#}");
        // The backend may still wait for the connection.
        let _ = TcpStream::connect(url.trim_start_matches("http://").trim_end_matches('/'));
        thread.join().unwrap();
    }
}

#[test]
fn returns_an_early_response_to_an_endless_body() {
    let (url, thread) = backend(|_, mut conn| {
        // Doesn't read the body, and keeps the connection open until the client closes it.
        conn.get_mut().write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n").unwrap();
        let _ = io::copy(&mut conn, &mut io::sink());
    });
    let mut request = Request::new("POST", &url).unwrap();
    request.body_stream = Some(BodyStream::new(io::repeat(b'x'), None));
    let transport = Transport::default();
    assert_eq!(transport.round_trip(&request).unwrap().status, 503);
    // The connection isn't reused, as the request is incomplete.
    thread.join().unwrap();
}

#[test]
fn sends_the_whole_body_after_an_interim_response() {
    let (url, thread) = backend(|_, mut conn| {
        conn.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
        let mut got = vec![0; 3_000_000];
        conn.read_exact(&mut got).unwrap();
        conn.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
    });
    let request = upload(&url, vec![b'x'; 3_000_000], Some(3_000_000));
    assert_eq!(Transport::default().round_trip(&request).unwrap().status, 200);
    thread.join().unwrap();
}

#[test]
fn cancels_waiting_for_a_response() {
    let (url, thread) = backend(|_, mut conn| {
        let _ = conn.read(&mut [0]);
    });
    let (cancel, canceled) = crossbeam_channel::bounded(0);
    let mut request = Request::get(&url).unwrap();
    request.cancel = Some(Canceler::from_channel(canceled));
    let canceler = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(cancel);
    });
    let start = Instant::now();
    let err = Transport::default().round_trip(&request).unwrap_err();
    assert_eq!(err.to_string(), "context canceled");
    assert!(start.elapsed() < Duration::from_secs(5));
    canceler.join().unwrap();
    thread.join().unwrap();
}

#[test]
fn times_out_waiting_for_headers() {
    let (url, thread) = backend(|_, mut conn| {
        let _ = conn.read(&mut [0]);
    });
    let mut transport = Transport::default();
    transport.response_header_timeout = Some(Duration::from_millis(50));
    let err = transport.round_trip(&Request::get(&url).unwrap()).unwrap_err();
    assert_eq!(err.to_string(), "net/http: timeout awaiting response headers");
    thread.join().unwrap();
}

/// Sends `request` and returns everything the server answers until it closes the connection.
fn exchange(addr: std::net::SocketAddr, request: &str) -> String {
    let mut conn = TcpStream::connect(addr).unwrap();
    conn.write_all(request.as_bytes()).unwrap();
    let mut out = Vec::new();
    conn.read_to_end(&mut out).unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn server_keeps_announced_lengths_and_limits_reads() {
    let timed_out = Arc::new(AtomicBool::new(false));
    let handler = httpserver::handler({
        let timed_out = Arc::clone(&timed_out);
        move |w, r| {
            match r.path() {
                "/length" => {
                    w.set_header("Content-Length", "6");
                    w.write_all(b"abc").unwrap();
                    w.flush().unwrap();
                    w.write_all(b"def").unwrap();
                }
                "/head" => w.set_header("Content-Length", "12345"),
                "/short" => {
                    w.set_header("Content-Length", "10");
                    w.write_all(b"abc").unwrap();
                }
                "/long" => {
                    w.set_header("Content-Length", "2");
                    w.write_all(b"ab").unwrap();
                    w.flush().unwrap();
                    w.write_all(b"c").unwrap();
                    w.flush().unwrap_err();
                }
                "/slow" => {
                    let limit = r.limit_body_reads(Instant::now() + Duration::from_millis(50));
                    timed_out.store(r.body.read(&mut [0; 10]).is_err(), Ordering::SeqCst);
                    drop(limit);
                    w.error("too slow", 408);
                }
                "/compressed" => {
                    w.write_all(b"small").unwrap();
                    w.flush().unwrap();
                }
                "/not-modified" => {
                    w.set_header("Content-Length", "10");
                    w.write_header(304);
                }
                "/encoded" => {
                    w.set_header("Content-Encoding", "zstd");
                    w.write_all(b"abc").unwrap();
                }
                _ => return false,
            }
            true
        }
    });
    let addrs = ["127.0.0.1:0".to_owned()];
    httpserver::serve(&addrs, handler, httpserver::ServeOptions::default());
    let addr = httpserver::local_addr(&addrs[0]).unwrap();
    let get = |path: &str, extra: &str| {
        exchange(addr, &format!("GET {path} HTTP/1.1\r\nHost: a\r\nConnection: close\r\n{extra}\r\n"))
    };

    let response = get("/length", "");
    assert!(response.contains("Content-Length: 6\r\n") && !response.contains("chunked"), "{response}");
    assert!(response.ends_with("\r\n\r\nabcdef"), "{response}");

    let response = exchange(addr, "HEAD /head HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n");
    assert!(response.contains("Content-Length: 12345\r\n") && response.ends_with("\r\n\r\n"), "{response}");

    // The connection ends although the client wants to keep it, so the cut is noticeable.
    let response = exchange(addr, "GET /short HTTP/1.1\r\nHost: a\r\n\r\n");
    assert!(response.contains("Content-Length: 10\r\n") && response.ends_with("\r\n\r\nabc"), "{response}");
    let response = exchange(addr, "GET /long HTTP/1.1\r\nHost: a\r\n\r\n");
    assert!(response.contains("Content-Length: 2\r\n") && response.ends_with("\r\n\r\nab"), "{response}");

    let response = exchange(addr, "POST /slow HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\n\r\n");
    assert!(timed_out.load(Ordering::SeqCst));
    assert!(response.starts_with("HTTP/1.1 408 "), "{response}");

    let response = get("/compressed", "Accept-Encoding: gzip\r\n");
    assert!(response.contains("Content-Encoding: gzip\r\n"), "{response}");

    // A response which has no body misses nothing, so the connection stays.
    let two =
        "GET /not-modified HTTP/1.1\r\nHost: a\r\n\r\nGET /length HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n";
    let response = exchange(addr, two);
    assert!(response.starts_with("HTTP/1.1 304 ") && response.ends_with("abcdef"), "{response}");

    // As in Go, the type of an encoded body isn't guessed.
    let response = get("/encoded", "");
    assert!(!response.contains("Content-Type"), "{response}");

    // Go's ValidHostHeader.
    for host in ["a b", "a/b", "a@b", "a\\b", "\u{e9}"] {
        let response = exchange(addr, &format!("GET /length HTTP/1.1\r\nHost: {host}\r\n\r\n"));
        assert!(response.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{host}: {response}");
    }
    for host in ["", "[::1%25eth0]:80", "a_b-c.d~:1"] {
        let response = exchange(addr, &format!("GET /length HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"));
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{host}: {response}");
    }
    httpserver::stop(&addrs).unwrap();
}
