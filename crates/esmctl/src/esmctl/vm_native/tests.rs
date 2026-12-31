use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use esm_http::client::Client as HttpClient;
use esm_http::promauth;

use super::*;
use crate::secrets::Masker;

#[test]
fn build_match_with_filter_failure() {
    // match with error
    assert!(build_match_with_filter(r#"{cluster~=".*"}"#, "http_request_count_total").is_err());
}

#[test]
fn build_match_with_filter_success() {
    let f = |filter: &str, metric_name: &str, expected: &str| {
        assert_eq!(build_match_with_filter(filter, metric_name).unwrap(), expected);
    };
    const NAME: &str = "http_request_count_total";

    // parsed metric with label
    f(
        r#"{__name__="http_request_count_total",cluster="kube1"}"#,
        NAME,
        r#"{cluster="kube1",__name__="http_request_count_total"}"#,
    );

    // metric name with label
    f(r#"http_request_count_total{cluster="kube1"}"#, NAME, r#"{cluster="kube1",__name__="http_request_count_total"}"#);

    // parsed metric with regexp value
    f(
        r#"{__name__="http_request_count_total",cluster=~"kube.*"}"#,
        NAME,
        r#"{cluster=~"kube.*",__name__="http_request_count_total"}"#,
    );

    // only label with regexp
    f(r#"{cluster=~".*"}"#, NAME, r#"{cluster=~".*",__name__="http_request_count_total"}"#);

    // only label with regexp, empty metric name
    f(r#"{cluster=~".*"}"#, "", r#"{cluster=~".*"}"#);

    // many labels in filter with regexp
    f(r#"{cluster=~".*",job!=""}"#, NAME, r#"{cluster=~".*",job!="",__name__="http_request_count_total"}"#);

    // all names
    f(r#"{__name__!=""}"#, NAME, r#"{__name__="http_request_count_total"}"#);

    // with many underscores labels
    f(r#"{__name__!="", __meta__!=""}"#, NAME, r#"{__meta__!="",__name__="http_request_count_total"}"#);

    // metric name has regexp
    f(r#"{__name__=~".*"}"#, NAME, r#"{__name__="http_request_count_total"}"#);

    // metric name has negative regexp
    f(r#"{__name__!~".*"}"#, NAME, r#"{__name__="http_request_count_total"}"#);

    // metric name has negative regex and metric name is empty
    f(r#"{__name__!~".*"}"#, "", r#"{__name__!~".*"}"#);
}

const CHUNK_SIZE: usize = 32 * 1024;

/// Accepts connections until the test binary exits, and handles each on a thread. Returns the URL.
fn serve(handle: impl Fn(TcpStream) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = Arc::new(handle);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let (conn, handle) = (conn.unwrap(), Arc::clone(&handle));
            std::thread::spawn(move || handle(conn));
        }
    });
    url
}

/// Reads up to the end of the head.
fn read_head(conn: &mut impl std::io::Read) -> bool {
    let mut head = Vec::new();
    let mut b = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if !matches!(conn.read(&mut b), Ok(1)) {
            return false;
        }
        head.push(b[0]);
    }
    true
}

/// Returns a server, which streams chunks of data. It will abort the response if `abort` is set.
fn new_export_server(chunks: usize, abort: bool) -> String {
    serve(move |mut conn| {
        if !read_head(&mut conn) {
            return;
        }
        let mut write = |data: &[u8]| conn.write_all(data).is_ok();
        write(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        for _ in 0..chunks {
            if !(write(b"8000\r\n") && write(&[0; CHUNK_SIZE]) && write(b"\r\n")) {
                return;
            }
        }
        if !abort {
            write(b"0\r\n\r\n");
        }
        let _ = conn.shutdown(Shutdown::Write);
    })
}

/// Reads a chunked body until its end or until it is cut off. Returns its size, and whether it is complete.
fn read_chunked_body(conn: &mut impl std::io::BufRead) -> (u64, bool) {
    let mut total = 0;
    loop {
        let mut line = String::new();
        if !matches!(conn.read_line(&mut line), Ok(n) if n > 0) {
            return (total, false);
        }
        let Ok(size) = u64::from_str_radix(line.trim(), 16) else { return (total, false) };
        let copied = std::io::copy(&mut std::io::Read::take(&mut *conn, size + 2), &mut std::io::sink());
        if copied.ok() != Some(size + 2) {
            return (total, false);
        }
        if size == 0 {
            return (total, true);
        }
        total += size;
    }
}

fn new_client(addr: &str) -> Client {
    Client {
        auth_cfg: promauth::HttpClientConfig::default().new_config(".").unwrap(),
        addr: addr.to_owned(),
        extra_labels: Vec::new(),
        http_client: HttpClient::default(),
        masker: Masker::default(),
    }
}

fn new_processor(src: &str, dst: &str) -> VmNativeProcessor {
    VmNativeProcessor {
        filter: Filter::default(),
        dst: new_client(dst),
        src: new_client(src),
        backoff: Backoff::new(1, 2.0, 1).unwrap(),
        stats: Mutex::new(Stats::new()),
        rate_limit: 0,
        inter_cluster: false,
        concurrency: 1,
        is_native: true,
        disable_per_metric_requests: false,
        state_dir: String::new(),
        src_headers: String::new(),
        dst_headers: String::new(),
    }
}

#[test]
fn vm_native_processor_run_single_export_failure_doesnt_hang() {
    let imports_started = Arc::new(AtomicI64::new(0));
    let imports_in_flight = Arc::new(AtomicI64::new(0));

    let src = new_export_server(4, true);

    // The destination reads the request body until it is closed, like vminsert does.
    let (started, in_flight) = (Arc::clone(&imports_started), Arc::clone(&imports_in_flight));
    let dst = serve(move |conn| {
        let mut conn = std::io::BufReader::new(conn);
        if !read_head(&mut conn) {
            return;
        }
        started.fetch_add(1, Ordering::SeqCst);
        in_flight.fetch_add(1, Ordering::SeqCst);
        let (_, is_complete) = read_chunked_body(&mut conn);
        assert!(!is_complete);
        let _ = conn.get_mut().write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
        in_flight.fetch_add(-1, Ordering::SeqCst);
    });

    let p = new_processor(&src, &dst);
    const ATTEMPTS: usize = 10;
    for i in 0..ATTEMPTS {
        let result = p.run_single(&Context::default(), &Filter::default(), &src, &dst, None);
        let err = format!("{:#}", result.expect_err(&format!("attempt {i}")));
        assert!(err.starts_with(&format!("failed to write into {dst:?}: ")), "{err}");
    }

    let n = imports_started.load(Ordering::SeqCst);
    assert_ne!(n, 0, "no import request reached the destination; the test doesn't exercise the checked code path");

    // Every failed attempt must abort its import request at the destination.
    // Otherwise, the requests pile up there for the whole lifetime of the migration.
    let deadline = Instant::now() + Duration::from_secs(5);
    while imports_in_flight.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let n = imports_in_flight.load(Ordering::SeqCst);
    assert_eq!(n, 0, "import requests are still in flight at the destination after {ATTEMPTS} failed attempts");
}

#[test]
fn vm_native_processor_run_single_success() {
    const CHUNKS: usize = 8;
    let got = Arc::new(AtomicI64::new(0));

    let src = new_export_server(CHUNKS, false);
    let received = Arc::clone(&got);
    let dst = serve(move |conn| {
        let mut conn = std::io::BufReader::new(conn);
        if read_head(&mut conn) {
            let (n, is_complete) = read_chunked_body(&mut conn);
            assert!(is_complete);
            received.fetch_add(n as i64, Ordering::SeqCst);
            conn.get_mut().write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        }
    });

    let p = new_processor(&src, &dst);
    p.run_single(&Context::default(), &Filter::default(), &src, &dst, None).unwrap();

    let want = CHUNKS * CHUNK_SIZE;
    assert_eq!(got.load(Ordering::SeqCst), want as i64, "unexpected number of bytes at the destination");
    assert_eq!(p.stats.lock().bytes, want as u64);
}

#[test]
fn vm_native_processor_run_single_import_failure() {
    let src = new_export_server(100, false);
    // It responds without reading the body.
    let dst = serve(|mut conn| {
        if read_head(&mut conn) {
            let body = "secret: k42";
            let len = body.len();
            let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {len}\r\n\r\n{body}");
            conn.write_all(response.as_bytes()).unwrap();
            // Closing the connection with unread data would discard the response.
            let _ = std::io::copy(&mut conn, &mut std::io::sink());
        }
    });
    let mut p = new_processor(&src, &dst);
    p.dst.masker = Masker::new("", "", "", "k42", "");
    let err = p.run_single(&Context::default(), &Filter::default(), &src, &dst, None).unwrap_err();
    let err = format!("{err:#}");
    assert!(err.ends_with("import request failed: unexpected response code 400: secret: xxxxx"), "{err}");
}

/// Otherwise the state of one user would let vmctl skip the data of another one.
#[test]
fn state_depends_on_the_credentials_in_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let time = parse_time("2024-01-01T00:00:00Z").unwrap();
    let mut paths = Vec::new();
    for src in ["http://u1:CANARY@src", "http://u2:CANARY@src", "http://u1:CANARY2@src", "http://src"] {
        let mut p = new_processor(src, "http://dst");
        p.state_dir = dir.path().to_str().unwrap().to_owned();
        let path = p.load_state(time, time).unwrap().path().to_owned();
        let header = std::fs::read_to_string(&path).unwrap();
        assert!(!header.contains("CANARY"), "{header}");
        assert_eq!(
            header.contains(r#"{"srcAddr":"http://src","dstAddr":"http://dst","#),
            src == "http://src",
            "{header}"
        );
        assert!(!paths.contains(&path), "{src}");
        paths.push(path);
    }
}
