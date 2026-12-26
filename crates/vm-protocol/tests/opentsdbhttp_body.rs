//! The OpenTSDB HTTP server streams request bodies to the handler, which limits their size
//! and concurrency, instead of buffering them per connection.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use parking_lot::Mutex;
use vm_protocol::ingestserver::opentsdbhttp::{self, HttpHandler};

fn connect(server: &opentsdbhttp::Server) -> TcpStream {
    let c = TcpStream::connect(server.local_addr()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c
}

fn response(c: &mut TcpStream) -> String {
    let mut buf = [0; 4096];
    let n = c.read(&mut buf).unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[test]
fn handler_reads_the_body_as_it_arrives() {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let handler: HttpHandler = Arc::new(move |req| {
        let mut first = [0; 4];
        req.body.read_exact(&mut first)?;
        tx.lock().send(first.to_vec())?;
        let mut rest = Vec::new();
        req.body.read_to_end(&mut rest)?;
        tx.lock().send(rest)?;
        Ok(())
    });
    let server = opentsdbhttp::must_start("127.0.0.1:0", false, handler);
    let recv = || rx.recv_timeout(Duration::from_secs(5)).expect("the handler didn't run");

    let mut c = connect(&server);
    // Bigger than any buffer the server may allocate up front.
    c.write_all(b"POST /api/put HTTP/1.1\r\nContent-Length: 100000000000\r\n\r\nabcd").unwrap();
    assert_eq!(recv(), b"abcd");
    // The body ends early when the client leaves, so the handler sends nothing more.
    let _ = c.shutdown(std::net::Shutdown::Both);

    // A chunked body, followed by another request on the same connection.
    let mut c = connect(&server);
    c.write_all(b"POST /api/put HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n").unwrap();
    assert_eq!(recv(), b"abcd");
    c.write_all(b"3;x=y\r\nefg\r\n2\r\nhi\r\n0\r\nTrailer: 1\r\n\r\n").unwrap();
    assert_eq!(recv(), b"efghi");
    assert!(response(&mut c).starts_with("HTTP/1.1 204"));
    c.write_all(b"POST /api/put HTTP/1.1\r\nContent-Length: 6\r\n\r\n123456").unwrap();
    assert_eq!(recv(), b"1234");
    assert_eq!(recv(), b"56");
    assert!(response(&mut c).starts_with("HTTP/1.1 204"));
    server.must_stop();
}

#[test]
fn short_and_unread_bodies() {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let handler: HttpHandler = Arc::new(move |req| {
        if req.uri == "/ignore" {
            return Ok(());
        }
        let mut body = Vec::new();
        let res = req.body.read_to_end(&mut body);
        tx.lock().send(res.map_err(|e| e.kind()))?;
        Ok(())
    });
    let server = opentsdbhttp::must_start("127.0.0.1:0", false, handler);

    for request in [
        "POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nab",
        "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nab",
        "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n",
    ] {
        let mut c = connect(&server);
        c.write_all(request.as_bytes()).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let res = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(res, Err(std::io::ErrorKind::UnexpectedEof), "{request:?}");
    }

    // A body the handler didn't read is skipped before the next request.
    let mut c = connect(&server);
    c.write_all(b"POST /ignore HTTP/1.1\r\nContent-Length: 4\r\n\r\nabcd").unwrap();
    assert!(response(&mut c).starts_with("HTTP/1.1 204"));
    c.write_all(b"POST /ignore HTTP/1.1\r\nContent-Length: 0\r\n\r\n").unwrap();
    assert!(response(&mut c).starts_with("HTTP/1.1 204"));

    // Unless it is too big to skip.
    let mut c = connect(&server);
    let head = b"POST /ignore HTTP/1.1\r\nContent-Length: 1000000\r\n\r\n";
    c.write_all(&[head.as_slice(), &vec![b'x'; 1_000_000]].concat()).unwrap();
    let response = response(&mut c);
    assert!(response.starts_with("HTTP/1.1 204") && response.contains("Connection: close"), "{response}");
    server.must_stop();
}
