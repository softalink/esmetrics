//! HTTP/1.1 details of the server, compared with Go's `net/http`.
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use esm_http::httpserver::{self, ServeOptions};

static ADDR: LazyLock<SocketAddr> = LazyLock::new(|| {
    let handler = httpserver::handler(|w, r| {
        match r.path() {
            "/echo" => {
                let mut body = Vec::new();
                if r.body.read_to_end(&mut body).is_err() {
                    w.error("cannot read the body", 400);
                    return true;
                }
                w.write_all(&body).unwrap();
            }
            "/form" => {
                let a = r.form_value("a").to_owned();
                let form = r.form().encode();
                let post = r.post_form().encode();
                write!(w, "{a}|{form}|{post}").unwrap();
            }
            "/info" => write!(w, "{}", r.query().encode()).unwrap(),
            "/header" => w.write_all(r.headers.value_bytes("X-T")).unwrap(),
            "/path" => w.write_all(&r.url.path_bytes()).unwrap(),
            "/ignore" => w.write_all(b"ignored").unwrap(),
            _ => return false,
        }
        true
    });
    let addrs = ["127.0.0.1:0".to_owned()];
    httpserver::serve(&addrs, handler, ServeOptions::default());
    httpserver::local_addr(&addrs[0]).unwrap()
});

fn connect() -> TcpStream {
    let conn = TcpStream::connect(*ADDR).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    conn
}

/// Sends `request`, closes the sending side and returns everything the server answers.
fn exchange(request: &[u8]) -> Vec<u8> {
    let mut conn = connect();
    conn.write_all(request).unwrap();
    conn.shutdown(Shutdown::Write).unwrap();
    let mut response = Vec::new();
    conn.read_to_end(&mut response).unwrap();
    response
}

fn split(response: &[u8]) -> (String, &[u8]) {
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    (String::from_utf8_lossy(&response[..end]).into_owned(), &response[end..])
}

#[test]
fn closes_at_once_if_a_large_body_is_left_unread() {
    let mut conn = connect();
    let start = Instant::now();
    conn.write_all(b"POST /health HTTP/1.1\r\nHost: x\r\nContent-Length: 9999999\r\n\r\n").unwrap();
    conn.write_all(&[b'x'; 1000]).unwrap();
    let mut all = String::new();
    conn.read_to_string(&mut all).unwrap();
    assert!(all.contains("Connection: close\r\n") && all.ends_with("OK"), "{all}");
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}

#[test]
fn delivers_the_response_while_the_client_still_uploads() {
    let mut conn = connect();
    conn.write_all(b"POST /ignore HTTP/1.1\r\nHost: x\r\nContent-Length: 4000000\r\n\r\n").unwrap();
    // Like real clients, this one reads while it sends. The upload fails once the server
    // is gone, which may also reset the connection after the response.
    let mut upload = conn.try_clone().unwrap();
    let upload = std::thread::spawn(move || upload.write_all(&vec![b'x'; 4_000_000]));
    let mut all = Vec::new();
    let _ = conn.read_to_end(&mut all);
    let _ = upload.join().unwrap();
    let all = String::from_utf8_lossy(&all);
    assert!(all.contains("Connection: close\r\n") && all.ends_with("ignored"), "{all}");
}

#[test]
fn announces_the_close_if_the_rest_of_a_body_is_bad() {
    // A chunked body of unknown length which turns out to be malformed while being skipped.
    let response = exchange(b"POST /ignore HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n");
    let (head, body) = split(&response);
    assert!(head.contains("Connection: close\r\n"), "{head}");
    assert_eq!(body, b"ignored");
}

#[test]
fn rejects_malformed_chunks() {
    for body in [
        " 2 \r\nhi\r\n0\r\n\r\n",
        "2\nhi\r\n0\r\n\r\n",
        "2\r\nhi\n0\r\n\r\n",
        "2\r\nhi\r\n0\r\nbad\r\n\r\n",
        // Stricter than Go.
        "2\r\nhi\r\n0\r\nT: 1\n\r\n\r\n",
    ] {
        let request = format!("POST /echo HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n{body}");
        let response = exchange(request.as_bytes());
        assert!(response.starts_with(b"HTTP/1.1 400 "), "{body:?}: {}", String::from_utf8_lossy(&response));
    }
}

#[test]
fn keeps_bytes_which_are_not_utf8() {
    let get = |request: &[u8]| {
        let response = exchange(request);
        let (head, body) = split(&response);
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}{}", String::from_utf8_lossy(body));
        body.to_vec()
    };
    assert_eq!(get(b"GET /info?a=\xff&b=%fe HTTP/1.1\r\nHost: x\r\n\r\n"), b"a=%FF&b=%FE");
    assert_eq!(get(b"GET /header HTTP/1.1\r\nHost: x\r\nX-T: a\xffb\r\n\r\n"), b"a\xffb");
    assert_eq!(get(b"GET /path?x=\xc3\xa9 HTTP/1.1\r\nHost: x\r\n\r\n"), b"/path");
    assert_eq!(get(b"GET /path HTTP/1.1\r\nHost: x\r\n\r\n"), b"/path");
    let body = get(
        b"POST /form?q=%fd HTTP/1.1\r\nHost: x\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 6\r\n\r\na=%ff\xfe",
    );
    assert_eq!(body, "\u{fffd}\u{fffd}|a=%FF%FE&q=%FD|a=%FF%FE".as_bytes());
}

#[test]
fn form_value_reads_multipart() {
    let body = "preamble\r\n--XX\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nval\r\n\
                --XX\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a.txt\"\r\n\
                Content-Type: text/plain\r\n\r\nfile data\r\n\
                --XX\r\nContent-Disposition: form-data; name=authKey\r\n\r\nk\r\n--y\r\n--XX--\r\nepilogue";
    let request = format!(
        "POST /form?a=query HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=XX\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let response = exchange(request.as_bytes());
    // As in Go, query values come before multipart ones.
    assert_eq!(split(&response).1, b"query|a=query&a=val&authKey=k%0D%0A--y|a=val&authKey=k%0D%0A--y");

    let body = "--XX\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nval\r\n--XX--\r\n";
    let request = format!(
        "POST /form HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=\"XX\"\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    assert_eq!(split(&exchange(request.as_bytes())).1, b"val|a=val|a=val");
}
