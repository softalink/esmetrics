//! Ports of the tests for request bodies in `main_test.go`.
use std::io::{self, Read};

use esm_http::Canceler;
use esm_http::httpserver::Body;

use super::super::body::{RequestBody, buffer_request_body};
use super::super::limiter::Context;
use super::*;

/// A backend which returns the request body.
fn echo() -> Backend {
    Backend::start(|r| BackendResponse::text(String::from_utf8(r.body.clone()).unwrap()))
}

fn config(backend: &Backend) -> String {
    format!("unauthorized_user:\n  url_prefix: {}/foo", backend.url())
}

#[test]
fn buffer_request_body_success() {
    let f = |body: &str, buffer: i64, max_to_retry: i64| {
        let backend = echo();
        let options = Options { buffer_sizes: BufferSizes { buffer, max_to_retry }, ..options() };
        let gateway = gateway_with(options, &config(&backend));
        let expected = if body.is_empty() { "statusCode=200".to_owned() } else { format!("statusCode=200\n{body}") };
        // Bodies come with their length and without it.
        let r = || Request::new("POST", "http://some-host.com").unwrap().with_body(body);
        assert_eq!(serve(&gateway, &mut r()).trim(), expected);
        let mut r = r();
        r.content_length = -1;
        assert_eq!(serve(&gateway, &mut r).trim(), expected);
    };

    // no body, no buffering, no retry
    f("", 0, 0);

    // no body, buffering on, no retry
    f("", 100, 0);

    // no body, no buffering, retry on
    f("", 0, 100);

    // no body, buffering on, retry on
    f("", 100, 100);

    // body smaller than buffer, retry max on
    f(&"abcdf".repeat(100), 101, 101);

    // body smaller than buffer
    f(&"abcdf".repeat(100), 501, 0);

    // body same size as buffer
    f(&"abcdf".repeat(100), 500, 0);

    // body bigger than a buffer
    f(&"abcdf".repeat(100), 499, 0);

    // body bigger than tmpBuf 8KiB used in buffering. An empty flag value means 0.
    f(&"a".repeat(32 * 1024), 16384, 0);

    f(&"a".repeat(32 * 1024), 16385, 0);

    f(&"a".repeat(32 * 1024), 16383, 0);
}

struct MockBody {
    head: io::Cursor<Vec<u8>>,
}

impl Read for MockBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.head.read(buf)? {
            0 => Err(io::Error::other("an error")),
            n => Ok(n),
        }
    }
}

#[test]
fn buffer_request_body_failure() {
    let f = |head: usize, expected: &str| {
        let backend = Backend::start(|_| panic!("backend is called"));
        let options = Options {
            buffer_sizes: BufferSizes { buffer: 2048, max_to_retry: 0 },
            max_queue_duration: Duration::from_millis(100),
            ..options()
        };
        let mut r = Request::new("POST", "http://some-host.com").unwrap();
        r.content_length = -1;
        r.body = Body::Boxed(Box::new(MockBody { head: io::Cursor::new(vec![0; head]) }));
        assert_eq!(serve(&gateway_with(options, &config(&backend)), &mut r).trim(), expected);
    };

    // an error at the beginning of reading
    f(0, "statusCode=400\ncannot read request body: an error");

    // an error after reading 1024 bytes, buffer size is 2048 bytes
    f(1024, "statusCode=400\ncannot read request body: an error");
}

fn buffer(data: &[u8], max_to_retry: i64, buffer: i64) -> RequestBody {
    let ctx = Context::new(Canceler::default(), Duration::from_secs(600));
    let body = Body::Boxed(Box::new(io::Cursor::new(data.to_vec())));
    buffer_request_body(&ctx, body, BufferSizes { buffer, max_to_retry }, "foo").unwrap()
}

fn test_string(len: usize) -> Vec<u8> {
    (0..len).map(|i| i as u8).collect()
}

fn read_all(r: &mut impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    r.read_to_end(&mut data).unwrap();
    data
}

#[test]
fn buffered_body_retry_success() {
    let f = |s: &[u8], max_to_retry: i64, buffer_size: i64| {
        let mut body = buffer(s, max_to_retry, buffer_size);
        assert!(body.can_retry(), "can_retry() must return true before reading anything");
        for _ in 0..5 {
            let mut reader = body.take_reader();
            assert_eq!(read_all(&mut reader), s);
            reader.close();
        }
    };

    f(b"", 100, 2000);
    f(b"foo", 100, 2000);
    f(b"foobar", 100, 2000);
    f(b"foobar", 100, 0);
    f(b"foobar", 100, -1);
    f(&test_string(1000), 1001, 2000);
    f(&test_string(1000), 1001, 500);
}

#[test]
fn buffered_body_retry_success_partial_read() {
    let f = |s: &[u8], max_to_retry: i64, buffer_size: i64| {
        // Check the case with partial read
        let mut body = buffer(s, max_to_retry, buffer_size);
        assert!(body.can_retry(), "can_retry must return true");
        for i in 0..s.len() {
            let mut buf = vec![0; i];
            let mut reader = body.take_reader();
            reader.read_exact(&mut buf).unwrap();
            assert_eq!(buf, s[..i]);
            reader.close();
        }
        assert_eq!(read_all(&mut body.take_reader()), s);
    };

    f(b"", 100, 2000);
    f(b"foo", 100, 2000);
    f(b"foobar", 100, 2000);
    f(b"foobar", 100, 0);
    f(b"foobar", 100, -1);
    f(&test_string(1000), 1001, 2000);
    f(&test_string(1000), 1001, 500);
}

#[test]
fn buffered_body_retry_failure_too_big_body() {
    let f = |s: &[u8], max_to_retry: i64, buffer_size: i64| {
        let mut body = buffer(s, max_to_retry, buffer_size);
        assert!(!body.can_retry(), "can_retry() must return false because of too big request body");
        let mut reader = body.take_reader();
        let mut data = vec![0; 1];
        reader.read_exact(&mut data).unwrap();
        data.extend(read_all(&mut reader));
        assert_eq!(data, s);
        reader.close();

        let mut data = Vec::new();
        reader.read_to_end(&mut data).expect_err("expecting an error");
        assert!(data.is_empty(), "unexpected non-empty data read: {data:?}");
    };

    const MAX_BODY_SIZE: i64 = 1000;
    let longer = test_string(1001);
    f(&longer, 0, 2 * MAX_BODY_SIZE);
    f(&longer, -1, 2 * MAX_BODY_SIZE);
    f(&longer, MAX_BODY_SIZE, 0);
    f(&longer, MAX_BODY_SIZE, -1);
    f(&longer, MAX_BODY_SIZE, MAX_BODY_SIZE);
    f(&longer, MAX_BODY_SIZE, 2 * MAX_BODY_SIZE);
    f(&test_string(2000), MAX_BODY_SIZE, 0);
}

#[test]
fn buffered_body_retry_disabled_by_max_request_body_size_to_retry() {
    let f = |s: &[u8], max_to_retry: i64, buffer_size: i64| {
        let mut body = buffer(s, max_to_retry, buffer_size);
        assert!(!body.can_retry(), "can_retry() must return false before reading anything");
        let mut reader = body.take_reader();
        assert_eq!(read_all(&mut reader), s);
        reader.close();

        let mut data = Vec::new();
        reader.read_to_end(&mut data).expect_err("expecting an error");
        assert!(data.is_empty(), "unexpected non-empty data read: {data:?}");
    };

    f(b"foobar", 0, 2048);
    f(&test_string(1000), 0, 2048);

    f(b"foobar", -1, 2048);
    f(&test_string(1000), -1, 2048);
}

/// Reproduces <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11508>
#[test]
fn buffered_body_data_race() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    std::thread::spawn({
        let requests = Arc::clone(&requests);
        move || {
            for conn in listener.incoming().map_while(Result::ok) {
                let requests = Arc::clone(&requests);
                std::thread::spawn(move || {
                    requests.fetch_add(1, Ordering::SeqCst);
                    let mut conn = BufReader::new(conn);
                    // Read request headers
                    let mut line = String::new();
                    while conn.read_line(&mut line).is_ok_and(|n| n > 0) && !line.trim().is_empty() {
                        line.clear();
                    }
                    // Immediately reply 503 without consuming full body
                    let response = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = conn.get_mut().write_all(response.as_bytes());
                });
            }
        }
    });
    let gateway = gateway(&format!(
        "
users:
- username: foo
  password: bar
  retry_status_codes: [503]
  url_prefix:
  - http://{addr}
  - http://{addr}
  - http://{addr}
"
    ));

    // size 200: body size 5KB <= 16KB maxRequestBodySizeToRetry (can_retry = true, retries across all 3 backends)
    // size 5000: body size 125KB > 16KB maxRequestBodySizeToRetry (can_retry = false, fails on 1st backend without retry)
    for (size, expected_status, expected_attempts) in [(200, 502, 3), (5000, 503, 1)] {
        for _ in 0..5 {
            let before = requests.load(Ordering::SeqCst);
            let mut r = Request::new("POST", "http://foo:bar@localhost/").unwrap();
            r.request_uri = "/".to_owned();
            r.remote_addr = "127.0.0.1:1234".to_owned();
            let mut r = r
                .with_body("large-request-body-chunk-".repeat(size))
                .with_header("Content-Type", "application/x-www-form-urlencoded");
            let response = serve(&gateway, &mut r);
            assert!(response.starts_with(&format!("statusCode={expected_status}\n")), "size {size}: {response}");
            assert_eq!(
                requests.load(Ordering::SeqCst) - before,
                expected_attempts,
                "unexpected attempts for size {size}"
            );
        }
    }
}
