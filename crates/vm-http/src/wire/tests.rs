use crate::netutil::unix::UnixStream;
use std::thread;

use super::*;

/// Reads a chunked body sent as `data`; returns it or the error text.
fn chunked(data: impl Into<Vec<u8>>) -> std::result::Result<Vec<u8>, String> {
    let data = data.into();
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    let writer = thread::spawn(move || {
        let _ = theirs.write_all(&data);
    });
    let mut wire = Wire::new(Box::new(ours), BareLf::Rejected);
    wire.framing = Framing::ChunkSize;
    let mut body = Vec::new();
    let mut buf = [0; 4096];
    let result = loop {
        match wire.read_body(&mut buf) {
            Ok(0) => break Ok(body),
            Ok(n) => body.extend_from_slice(&buf[..n]),
            Err(e) => break Err(e.to_string()),
        }
    };
    drop(wire);
    writer.join().unwrap();
    result
}

#[test]
fn accepts_what_go_accepts() {
    for ok in [
        "2\r\nhi\r\n0\r\n\r\n",
        "2 \t\r\nhi\r\n0\r\n\r\n",
        "2;a=b\r\nhi\r\n0;x\r\n\r\n",
        "2\r\nhi\r\n0\r\nT: 1\r\nU:2\r\n folded\r\n\r\n",
    ] {
        assert_eq!(chunked(ok).as_deref(), Ok(&b"hi"[..]), "{ok:?}");
    }
}

#[test]
fn rejects_what_go_rejects() {
    for bad in [
        " 2 \r\nhi\r\n0\r\n\r\n",
        "2\nhi\r\n0\r\n\r\n",
        "2\r\nhi\n0\r\n\r\n",
        "2\r\r\nhi\r\n0\r\n\r\n",
        "2\r\nhi\r\n0\n\r\n",
        "2\r\nhi\r\n0\r\n\n",
        "2\r\nhi\r\n0\r\nbad\r\n\r\n",
        "2\r\nhi\r\n0\r\n: v\r\n\r\n",
        "2\r\nhi\r\n0\r\n v\r\n\r\n",
        "2\r\nhi\r\n0\r\nb\x01d: v\r\n\r\n",
    ] {
        assert!(chunked(bad).is_err(), "{bad:?}");
    }
}

/// Stricter than Go, which ends the trailers at an empty line with a bare LF: a proxy in front may see other
/// ends of the message.
#[test]
fn rejects_trailers_with_a_bare_lf() {
    for bad in
        ["T: 1\n\n", "T: 1\r\n\nGET / HTTP/1.1\r\n\r\n", "T: 1\n\r\n\r\n", "T: 1\nU: 2\r\n\r\n", "\nT: 1\r\n\r\n"]
    {
        assert!(chunked(format!("2\r\nhi\r\n0\r\n{bad}")).is_err(), "{bad:?}");
    }
    // Without waiting for more data.
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(b"0\r\nT: 1\n\n").unwrap();
    ours.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let mut wire = Wire::new(Box::new(ours), BareLf::Rejected);
    wire.framing = Framing::ChunkSize;
    assert_eq!(wire.read_body(&mut [0; 16]).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// The trailers end at their first empty line, in responses even a bare LF one, as in Go. What follows is
/// the next message.
#[test]
fn leaves_what_follows_the_trailers() {
    for (end, next, bare_lf) in [
        ("\r\n", "GET / ", BareLf::Rejected),
        ("T: 1\r\n\r\n", "GET / ", BareLf::Rejected),
        ("T: 1\r\n\r\n", "HTTP/1.1 ", BareLf::Accepted),
        ("T: 1\n\n", "HTTP/1.1 200 OK\r\n\r\n", BareLf::Accepted),
    ] {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(format!("0\r\n{end}{next}").as_bytes()).unwrap();
        let mut wire = Wire::new(Box::new(ours), bare_lf);
        wire.framing = Framing::ChunkSize;
        assert_eq!(wire.read_body(&mut [0; 16]).unwrap(), 0, "{end:?}");
        assert_eq!(wire.buffered(), next.as_bytes(), "{end:?}");
    }
}

#[test]
fn bounds_trailers_and_chunk_overhead() {
    let trailers = format!("0\r\n{}\r\n", "T: 0123456789\r\n".repeat(1000));
    assert_eq!(chunked(trailers), Err("http: suspiciously long trailer after chunked body".to_owned()));
    let extensions = format!("{}0\r\n\r\n", format!("1;{}\r\nx\r\n", "e".repeat(4000)).repeat(8));
    assert_eq!(chunked(extensions), Err("chunked encoding contains too much non-data".to_owned()));
}
