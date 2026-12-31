//! The server over real sockets.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use esm_http::httpserver::{self, ServeOptions};

const ADDR: &str = "127.0.0.1:0";

fn start() -> String {
    let handler = httpserver::handler(|w, r| {
        match r.path() {
            "/echo" => {
                let mut body = Vec::new();
                r.body.read_to_end(&mut body).unwrap();
                w.write_all(&body).unwrap();
            }
            "/large" => {
                for i in 0..5000 {
                    writeln!(w, "line {i}").unwrap();
                }
            }
            "/ignore" => w.write_all(b"ignored").unwrap(),
            "/abort" => {
                w.write_all(b"partial").unwrap();
                httpserver::errorf(w, r, &anyhow::anyhow!("<broken>"));
            }
            "/slow" => {
                let _ = r.cancel_channel().recv_timeout(Duration::from_secs(20));
                w.write_all(if r.is_canceled() { b"canceled" } else { b"done" }).unwrap();
            }
            _ => return false,
        }
        true
    });
    httpserver::serve(&[ADDR.to_owned()], handler, ServeOptions::default());
    httpserver::local_addr(ADDR).unwrap().to_string()
}

struct Response {
    head: String,
    body: Vec<u8>,
}

/// Reads one response with a `Content-Length` or chunked body.
fn read_response(conn: &mut TcpStream) -> Response {
    let mut data = Vec::new();
    let mut byte = [0];
    while !data.ends_with(b"\r\n\r\n") {
        conn.read_exact(&mut byte).unwrap();
        data.push(byte[0]);
    }
    let head = String::from_utf8(data).unwrap();
    let mut read_line = |conn: &mut TcpStream| {
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            conn.read_exact(&mut byte).unwrap();
            line.push(byte[0]);
        }
        String::from_utf8(line).unwrap().trim().to_owned()
    };
    let mut body = Vec::new();
    if head.contains("Transfer-Encoding: chunked") {
        loop {
            let n = usize::from_str_radix(&read_line(conn), 16).unwrap();
            if n == 0 {
                read_line(conn);
                break;
            }
            let mut chunk = vec![0; n + 2];
            conn.read_exact(&mut chunk).unwrap();
            body.extend_from_slice(&chunk[..n]);
        }
    } else if let Some(n) = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")) {
        body = vec![0; n.parse().unwrap()];
        conn.read_exact(&mut body).unwrap();
    }
    Response { head, body }
}

fn gunzip(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(data).read_to_end(&mut out).unwrap();
    out
}

#[test]
fn serves_requests() {
    let addr = start();
    let mut conn = TcpStream::connect(&addr).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut get = |request: &str| {
        conn.write_all(request.as_bytes()).unwrap();
        read_response(&mut conn)
    };

    let r = get("GET /health HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(r.head.starts_with("HTTP/1.1 200 OK\r\n"), "{}", r.head);
    assert!(r.head.contains("Content-Type: text/plain; charset=utf-8\r\n") && r.head.contains("Vary: Accept-Encoding"));
    assert_eq!(r.body, b"OK");

    // A chunked request body on the same connection.
    let r = get(
        "POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;e=1\r\nde\r\n0\r\nT: 1\r\n\r\n",
    );
    assert_eq!(r.body, b"abcde");

    // An unread body is skipped.
    let r = get("POST /ignore HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nbody");
    assert_eq!(r.body, b"ignored");

    let r = get("GET /large HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\n\r\n");
    assert!(r.head.contains("Content-Encoding: gzip") && r.head.contains("chunked"), "{}", r.head);
    let text = gunzip(&r.body);
    assert!(text.starts_with(b"line 0\n") && text.ends_with(b"line 4999\n"));

    // A small compressible body below the chunking threshold.
    let body = "x".repeat(2000);
    let r =
        get(&format!("POST /echo HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\nContent-Length: 2000\r\n\r\n{body}"));
    assert!(r.head.contains("Content-Encoding: gzip") && r.head.contains("Content-Length: "), "{}", r.head);
    assert_eq!(gunzip(&r.body), body.as_bytes());

    let r = get("GET /nope HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(r.head.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    assert_eq!(r.body, b"unsupported path requested: \"/nope\"\n");

    // HEAD announces the length without sending the body, and `close` ends the connection.
    conn.write_all(b"HEAD /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut all = String::new();
    conn.read_to_string(&mut all).unwrap();
    assert!(all.contains("Connection: close\r\n") && all.contains("Content-Length: 2\r\n"), "{all}");
    assert!(all.ends_with("\r\n\r\n"), "{all}");

    // Expect: 100-continue is answered when the handler reads the body.
    let mut conn = TcpStream::connect(&addr).unwrap();
    conn.write_all(b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n").unwrap();
    assert!(read_response(&mut conn).head.starts_with("HTTP/1.1 100 Continue"));
    conn.write_all(b"hi").unwrap();
    assert_eq!(read_response(&mut conn).body, b"hi");

    // A failure after the response started breaks the chunked stream.
    conn.write_all(b"GET /abort HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut all = String::new();
    conn.read_to_string(&mut all).unwrap();
    assert!(all.contains("&lt;broken&gt;"), "{all}");
    assert!(all.ends_with("see the last line in the response and/or in the server log for the reason\n"), "{all}");

    // Bad requests.
    let mut conn = TcpStream::connect(&addr).unwrap();
    conn.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let mut all = String::new();
    conn.read_to_string(&mut all).unwrap();
    assert!(all.starts_with("HTTP/1.1 400 Bad Request"), "{all}");

    // Shutdown closes idle connections at once and cancels the request in flight.
    let mut idle = TcpStream::connect(&addr).unwrap();
    let mut busy = TcpStream::connect(&addr).unwrap();
    busy.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let started = std::time::Instant::now();
    httpserver::stop(&[ADDR.to_owned()]).unwrap();
    assert!(started.elapsed() < Duration::from_secs(7));
    assert_eq!(idle.read(&mut [0; 1]).unwrap(), 0);
    let r = read_response(&mut busy);
    assert_eq!(r.body, b"canceled");
    assert!(TcpStream::connect(&addr).is_err());
}
