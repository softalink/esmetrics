//! The OpenTSDB HTTP server answers `Expect: 100-continue`, as Go's `net/http` does.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use esm_protocol::ingestserver::opentsdbhttp;
use esm_protocol::writeconcurrencylimiter::ErrorWithStatusCode;

fn read_until(conn: &mut TcpStream, end: &str) -> String {
    let mut data = Vec::new();
    let mut byte = [0];
    while !data.ends_with(end.as_bytes()) {
        let got = conn.read(&mut byte);
        assert!(matches!(got, Ok(1)), "{got:?} after {:?}", String::from_utf8_lossy(&data));
        data.push(byte[0]);
    }
    String::from_utf8(data).unwrap()
}

#[test]
fn expect_continue_and_error_status() {
    let handler: opentsdbhttp::HttpHandler = Arc::new(|r| {
        if r.uri == "/busy" {
            return Err(ErrorWithStatusCode { err: anyhow::anyhow!("busy"), status_code: 503 }.into());
        }
        let mut body = Vec::new();
        r.body.read_to_end(&mut body)?;
        anyhow::ensure!(body == b"hello", "bad body {body:?}");
        Ok(())
    });
    let server = opentsdbhttp::must_start("127.0.0.1:0", false, handler);
    let address = server.local_addr();
    let connect = || {
        let conn = TcpStream::connect(address).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        conn
    };
    let head =
        |uri: &str| format!("POST {uri} HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n");

    let mut conn = connect();
    // Twice, to see that the connection is kept.
    for _ in 0..2 {
        conn.write_all(head("/api/put").as_bytes()).unwrap();
        assert_eq!(read_until(&mut conn, "\r\n\r\n"), "HTTP/1.1 100 Continue\r\n\r\n");
        conn.write_all(b"hello").unwrap();
        assert!(read_until(&mut conn, "\r\n\r\n").starts_with("HTTP/1.1 204 "));
    }

    // A handler which doesn't read the body gets no `100 Continue`, and the connection closes.
    let mut conn = connect();
    conn.write_all(head("/busy").as_bytes()).unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 503 Service Unavailable\r\n"), "{response}");
    assert!(response.contains("Connection: close\r\n") && response.ends_with("busy\n"), "{response}");
    server.must_stop();
}
