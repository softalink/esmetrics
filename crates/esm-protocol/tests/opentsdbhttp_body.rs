//! The OpenTSDB HTTP server streams request bodies to the handler, which limits their size
//! and concurrency, instead of buffering them per connection.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use esm_protocol::ingestserver::opentsdbhttp::{self, HttpHandler};
use parking_lot::Mutex;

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

/// Another reading of the framing than the one of a proxy in front would let requests be smuggled.
#[test]
fn ambiguous_framing_is_rejected() {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let handler: HttpHandler = Arc::new(move |req| {
        let mut body = String::new();
        req.body.read_to_string(&mut body)?;
        tx.lock().send(body)?;
        Ok(())
    });
    let server = opentsdbhttp::must_start("127.0.0.1:0", false, handler);
    let send = |head: &str, body: &str| {
        let mut c = connect(&server);
        c.write_all(format!("POST / {head}\r\n\r\n{body}").as_bytes()).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let mut response = Vec::new();
        // Closing with unread data may reset the connection.
        let _ = c.read_to_end(&mut response);
        String::from_utf8_lossy(&response).into_owned()
    };
    for headers in [
        "Content-Length: 3\r\nContent-Length: 5",
        "Content-Length: +3",
        "Content-Length:",
        "Content-Length: 3, 3",
        "Content-Length : 3",
        "Transfer-Encoding: gzip, chunked",
        "Transfer-Encoding: identity\r\nContent-Length: 3",
        "Transfer-Encoding:\r\nContent-Length: 3",
        "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked",
        "Transfer-Encoding: chunked\r\nTransfer-Encoding: identity",
        "Transfer-Encoding : chunked\r\nContent-Length: 3",
        "Transfer-Encoding: \u{b}chunked\r\nContent-Length: 3",
        "Transfer-Encoding: \u{a0}chunked\r\nContent-Length: 3",
        "Content-Length: \u{b}3",
        "Transfer-Encoding: chunked\r\r\nContent-Length: 3",
        "Content-Length: 3\r\n\r",
    ] {
        let response = send(&format!("HTTP/1.1\r\n{headers}"), "3\r\nabc\r\n0\r\n\r\n");
        assert_eq!(response, "", "{headers:?}");
        assert!(rx.try_recv().is_err(), "{headers:?}");
    }
    // What Go accepts.
    for (head, body) in [
        ("HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 3", "abc"),
        ("HTTP/1.1\r\nTransfer-Encoding: Chunked", "3\r\nabc\r\n0\r\n\r\n"),
        ("HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked", "3\r\nabc\r\n0\r\n\r\n"),
        ("HTTP/1.0\r\nTransfer-Encoding: gzip\r\nContent-Length: 3", "abc"),
    ] {
        let response = send(head, body);
        assert!(response.starts_with("HTTP/1.1 204"), "{head:?}: {response}");
        assert_eq!(rx.try_recv().as_deref(), Ok("abc"), "{head:?}");
    }
    server.must_stop();
}

#[test]
fn chunks_are_parsed_strictly() {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let handler: HttpHandler = Arc::new(move |req| {
        let mut body = String::new();
        let res = req.body.read_to_string(&mut body);
        tx.lock().send(res.map(|_| body).map_err(|e| e.kind()))?;
        Ok(())
    });
    let server = opentsdbhttp::must_start("127.0.0.1:0", false, handler);
    let send = |body: &str| {
        let mut c = connect(&server);
        let head = "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        c.write_all(format!("{head}{body}").as_bytes()).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap()
    };
    let long_extension = format!("3;{}\r\nabc\r\n0\r\n\r\n", "x".repeat(5000));
    let long_trailers = format!("3\r\nabc\r\n0\r\n{}\r\n", "T: 0123456789\r\n".repeat(1000));
    for body in [
        "+3\r\nabc\r\n0\r\n\r\n",
        "-3\r\nabc\r\n0\r\n\r\n",
        "0x3\r\nabc\r\n0\r\n\r\n",
        " 3\r\nabc\r\n0\r\n\r\n",
        "3 ;x\r\nabc\r\n0\r\n\r\n",
        "\r\nabc\r\n0\r\n\r\n",
        ";x\r\nabc\r\n0\r\n\r\n",
        "00000000000000003\r\nabc\r\n0\r\n\r\n",
        "3\nabc\r\n0\r\n\r\n",
        "3\r\r\nabc\r\n0\r\n\r\n",
        "3\r\nabc\n0\r\n\r\n",
        "3\r\nabc0\r\n\r\n",
        "3\r\nabcde\r\n0\r\n\r\n",
        long_extension.as_str(),
        "3\r\nabc\r\n0\r\nT: 1\n\r\n",
        "3\r\nabc\r\n0\r\nT: 1\r\n\n",
        "3\r\nabc\r\n0\r\n\n",
        "3\r\nabc\r\n0\r\nbad\r\n\r\n",
        "3\r\nabc\r\n0\r\n: v\r\n\r\n",
        "3\r\nabc\r\n0\r\n v\r\n\r\n",
        "3\r\nabc\r\n0\r\nb\x01d: v\r\n\r\n",
        long_trailers.as_str(),
    ] {
        assert_eq!(send(body), Err(std::io::ErrorKind::InvalidData), "{body:?}");
    }
    for body in [
        "3\r\nabc\r\n0\r\n\r\n",
        "0003 \t\r\nabc\r\n0\r\n\r\n",
        "3;a=\"b\";c\r\nabc\r\n0;d\r\nTrailer: 1\r\n\r\n",
        "1\r\na\r\n2\r\nbc\r\n00\r\n\r\n",
    ] {
        assert_eq!(send(body).as_deref(), Ok("abc"), "{body:?}");
    }
    assert_eq!(send(&format!("A\r\n{0}\r\na\r\n{0}\r\n0\r\n\r\n", "0123456789")).unwrap().len(), 20);
    server.must_stop();
}
