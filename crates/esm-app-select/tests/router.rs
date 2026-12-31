//! The router over a real storage, HTTP server and fake vmalert. The storage and the flags are
//! process-wide, so this is the only test of the binary.
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use esm_app_select::start_vmselect_server;
use esm_app_storage::{InitOptions, Sample};
use esm_http::handshake::{self, Conn as _, SocketConn};
use esm_http::httpserver::{self, Request, ResponseWriter, ServeOptions};
use esm_runtime::metrics;
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::tenant::Tenant;

fn call(method: &str, target: &str, headers: &[(&str, &str)]) -> (bool, ResponseWriter) {
    let mut r = Request::new(method, target).unwrap();
    for (name, value) in headers {
        r = r.with_header(name, value);
    }
    let mut w = ResponseWriter::recorder();
    let handled = esm_app_select::request_handler(&mut w, &mut r);
    (handled, w)
}

fn body(w: &ResponseWriter) -> String {
    String::from_utf8_lossy(w.body()).into_owned()
}

fn get(target: &str) -> (u16, String) {
    let (handled, w) = call("GET", target, &[]);
    assert!(handled, "{target} isn't handled");
    (w.status(), body(&w))
}

fn metric(name: &str) -> String {
    let mut out = String::new();
    metrics::write_prometheus(&mut out);
    let line = out.lines().find(|l| l.strip_prefix(name).is_some_and(|rest| rest.starts_with(' ')));
    line.unwrap_or_else(|| panic!("no metric {name}")).rsplit(' ').next().unwrap().to_owned()
}

/// Answers one request with its head, and returns it.
fn fake_vmalert(ln: TcpListener) {
    for conn in ln.incoming() {
        let Ok(mut conn) = conn else { return };
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") && conn.read(&mut byte).is_ok_and(|n| n == 1) {
            head.push(byte[0]);
        }
        let _ = write!(
            conn,
            "HTTP/1.1 201 Created\r\nX-Back: 1\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            head.len()
        );
        let _ = conn.write_all(&head);
    }
}

fn check_limiter() {
    // No request fits into a limiter without slots.
    esm_app_select::init(0, Duration::from_millis(30));
    let (handled, w) = call("GET", "/api/v1/query?query=1", &[]);
    assert!(handled);
    assert_eq!(w.status(), 429);
    assert_eq!(w.headers().value("Retry-After"), "10");
    assert_eq!(
        body(&w),
        "couldn't start executing the request in 0.030 seconds, since -search.maxConcurrentRequests=0 concurrent requests \
         are executed. Possible solutions: to reduce query load; to add more compute resources to the server; \
         to increase -search.maxQueueDuration=30ms; to increase -search.maxQueryDuration; to increase -search.maxConcurrentRequests\n"
    );
    // Unknown paths wait too, as in Go.
    assert_eq!(get("/unknown").0, 429);
    // The simple requests aren't limited.
    assert_eq!(get("/api/v1/status/buildinfo").0, 200);
    assert_eq!(metric("vm_concurrent_select_limit_reached_total"), "2");
    assert_eq!(metric("vm_concurrent_select_limit_timeout_total"), "2");
    esm_app_select::stop();
}

fn check_routes(addr: &str) {
    assert_eq!(metric("vm_concurrent_select_capacity"), "4");
    let (status, got) = get("/prometheus/api/v1/query?query=1%2B1&time=100");
    assert_eq!(status, 200, "{got}");
    assert!(got.contains(r#""value":[100,"2"]"#), "{got}");
    let (handled, w) = call("GET", "/api/v1/labels", &[]);
    assert!(handled);
    assert_eq!(w.headers().value("Access-Control-Allow-Origin"), "*");
    let (handled, w) = call("GET", "/unknown", &[]);
    assert!(!handled && w.body().is_empty());

    let (status, got) = get("/render?format=x");
    assert_eq!(status, 400);
    assert_eq!(got, "error in \"/render\": unsupported format=\"x\"; supported values: json\n");
    let (status, got) = get("/api/v1/status/top_queries?topN=x");
    assert_eq!(status, 400);
    assert!(got.contains("cannot query status endpoint: cannot parse `topN` arg"), "{got}");
    assert_eq!(get("/tags/tagSeries").0, 501);
    for page in ["/metric-relabel-debug", "/target-relabel-debug"] {
        let (_, w) = call("GET", page, &[]);
        assert_eq!((w.status(), w.headers().value("Content-Type")), (200, "text/html; charset=utf-8"), "{page}");
        let (status, got) = get(&format!("{page}?format=json&id=42"));
        assert_eq!(status, 200);
        assert!(got.contains("cannot find target for id=42"), "{got}");
    }
    assert_eq!(get("/graphite/tags/autoComplete/tags"), (200, "[]".to_owned()));
    assert_eq!(get("/graphite/tags/foo").0, 200);

    // State changing requests need the key and a method other than GET.
    let delete = "/api/v1/admin/tsdb/delete_series?match[]=up";
    assert_eq!(get(delete).0, 401);
    assert_eq!(get(&format!("{delete}&authKey=top-secret")).0, 405);
    let (_, w) = call("POST", &format!("{delete}&authKey=top-secret"), &[]);
    assert_eq!(w.status(), 204, "{}", body(&w));
    let (_, w) = call("POST", "/tags/delSeries?path=a&authKey=wrong", &[]);
    assert_eq!(w.status(), 401);
    let (_, w) = call("POST", "/api/v1/admin/status/metric_names_stats/reset", &[]);
    assert_eq!(w.status(), 204, "{}", body(&w));

    let (status, got) = get("/api/v1/status/metric_names_stats?limit=abc");
    assert_eq!(status, 400);
    assert_eq!(got, "cannot parse `limit` arg \"abc\": strconv.Atoi: parsing \"abc\": invalid syntax\n");
    let (status, got) = get("/api/v1/status/metric_names_stats?match_pattern=(");
    assert_eq!(status, 400);
    assert_eq!(got, "match_pattern=\"(\" must be valid regex: error parsing regexp: missing closing ): `(`\n");
    let (status, got) = get("/api/v1/status/metric_names_stats");
    assert_eq!(status, 200);
    assert!(got.starts_with(r#"{"status":"success","statsCollectedSince":"#) && got.ends_with(r#""records":[]}"#));

    let (_, w) = call("GET", "/graph?b=2&a=1", &[]);
    assert_eq!((w.status(), w.headers().value("Location")), (302, "graph/?a=1&b=2"));
    let (_, w) = call("GET", "/prometheus/esmui?b=2&a=1", &[]);
    assert_eq!((w.status(), w.headers().value("Location")), (302, "esmui/?a=1&b=2"));
    let (_, w) = call("GET", "/prometheus/vmui/index.html?q=1", &[]);
    assert_eq!((w.status(), w.headers().value("Location")), (301, "./?q=1"));
    let (_, w) = call("GET", "/graph/", &[]);
    assert_eq!((w.status(), w.headers().value("Content-Type")), (200, "text/html; charset=utf-8"));
    let (_, w) = call("GET", "/vmui/robots.txt", &[("Range", "bytes=0-9")]);
    assert_eq!((w.status(), body(&w).len()), (206, 10));
    assert_eq!(w.headers().value("Content-Range"), "bytes 0-9/67");
    let (status, got) = get("/vmui/assets/");
    assert!(status == 200 && got.contains("<a href=\"favicon.svg\">favicon.svg</a>\n"), "{got}");
    assert_eq!(get("/vmui/missing"), (404, "404 page not found\n".to_owned()));
    assert_eq!(get("/vmui/timezone"), (200, r#"{"timezone": "UTC"}"#.to_owned()));
    assert_eq!(get("/vmui/custom-dashboards"), (200, r#"{"dashboardsSettings": []}"#.to_owned()));
    assert!(get("/esmui/").1.contains("<title>EsMetrics UI</title>"));
    for file in ["", "assets/", "assets/favicon.svg", "config.json", "custom-dashboards", "timezone", "missing"] {
        let want = get(&format!("/vmui/{file}"));
        for prefix in ["/esmui", "/prometheus/esmui", "/graph"] {
            assert_eq!(get(&format!("{prefix}/{file}")), want, "{prefix}/{file}");
        }
    }

    // The proxy to vmalert, over a socket.
    for path in ["/api/v1/rules", "/vmalert/x"] {
        let mut conn = TcpStream::connect(addr).unwrap();
        write!(conn, "GET /prometheus{path}?a=b HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").unwrap();
        let mut got = String::new();
        conn.read_to_string(&mut got).unwrap();
        assert!(got.starts_with("HTTP/1.1 201 Created\r\n"), "{got}");
        assert!(got.contains("X-Back: 1\r\n"), "{got}");
        assert!(got.contains(&format!("GET {path}?a=b HTTP/1.1\r\n")), "{got}");
        assert!(got.contains("X-Forwarded-For: 127.0.0.1\r\n"), "{got}");
        assert!(!got.contains("Authorization"), "{got}");
    }

    assert_eq!(metric(r#"vm_http_requests_total{path="/api/v1/admin/tsdb/delete_series"}"#), "1");
    assert_eq!(metric(r#"vm_http_requests_total{path="/api/v1/admin/status/metric_names_stats/reset"}"#), "1");
    assert_eq!(metric(r#"vm_http_request_errors_total{path="/render"}"#), "1");
}

/// A client which closes only its sending side gets the error of its canceled query.
fn check_canceled(addr: &str) {
    let vms = esm_app_storage::storage();
    for i in 0..200 {
        let mut labels = Vec::new();
        marshal_metric_name_raw(&mut labels, Tenant {}, [(&b"i"[..], i.to_string().as_bytes())]);
        let sample =
            |i: i64| Sample { metric_group: b"m", timestamp: 1_767_225_600_000 + i * 1000, value: i as f64 / 2.0 };
        vms.rows_inserter().unwrap().add(&labels, &(0..20_000).map(sample).collect::<Vec<_>>());
    }
    esm_app_storage::debug_flush();

    // It takes many seconds.
    let query = "quantile_over_time(0.5,m[2h])&start=1767225600&end=1767245600&step=2&nocache=1";
    let mut conn = TcpStream::connect(addr).unwrap();
    write!(conn, "GET /api/v1/query_range?query={query} HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    conn.shutdown(Shutdown::Write).unwrap();
    let mut got = String::new();
    conn.read_to_string(&mut got).unwrap();
    assert!(got.starts_with("HTTP/1.1 422 "), "{got}");
    assert!(got.contains(r#"{"status":"error","errorType":"422","error":"error when executing query="#), "{got}");
    assert!(got.ends_with(r#": context canceled"}"#), "{got}");
    assert_eq!(metric(r#"vm_http_request_errors_total{path="/api/v1/query_range"}"#), "0");
}

/// Calls the RPC server of the storage with compression in both directions.
fn check_rpc(addr: &str) {
    let conn = SocketConn::new(TcpStream::connect(addr).unwrap());
    let bc = handshake::esselect_client(Arc::new(conn), 1).unwrap();
    let send = |data: &[u8]| {
        assert_eq!(bc.write(data).unwrap(), data.len());
        bc.flush().unwrap();
    };
    let packet = |data: &[u8]| {
        send(&(data.len() as u64).to_be_bytes());
        send(data);
    };
    let read = |n: usize| {
        let mut data = vec![0; n];
        let mut read = 0;
        while read < n {
            let got = bc.read(&mut data[read..]).unwrap();
            assert_ne!(got, 0, "unexpected EOF");
            read += got;
        }
        data
    };
    let read_packet = || {
        let size = u64::from_be_bytes(read(8).try_into().unwrap());
        read(size as usize)
    };
    for _ in 0..3 {
        packet(b"seriesCount_v4");
        send(&[0]);
        send(&10u32.to_be_bytes());
        send(&[0; 8]);
        assert_eq!(read_packet(), b"", "unexpected remote error");
        assert_eq!(read(8), [0; 8], "unexpected series count");
        assert_eq!(read_packet(), b"", "unexpected trace");
    }
    packet(b"tenants_v1");
    send(&[0]);
    send(&10u32.to_be_bytes());
    send(&[0; 16]);
    assert_eq!(read_packet(), b"");
    assert_eq!(read_packet(), b"0:0");
    assert_eq!(read_packet(), b"");
    assert_eq!(read_packet(), b"");
    bc.close();
}

#[test]
fn serves_the_paths_of_vmselect() {
    let dir = tempfile::tempdir().unwrap();
    let esmalert = TcpListener::bind("127.0.0.1:0").unwrap();
    let free_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let vmselect_addr = format!("127.0.0.1:{free_port}");
    let flags = [
        format!("-vmselectAddr={vmselect_addr}"),
        format!("-storageDataPath={}", dir.path().display()),
        "-retentionPeriod=100y".to_owned(),
        "-deleteAuthKey=top-secret".to_owned(),
        format!("-vmalert.proxyURL=http://user:password@{}", esmalert.local_addr().unwrap()),
        "-search.logSlowQueryDuration=1ns".to_owned(),
    ];
    std::thread::spawn(move || fake_vmalert(esmalert));
    esm_app_select::init_secret_flags();
    esm_runtime::envflag::parse_flags(flags).unwrap();
    esm_app_storage::init(InitOptions {
        vmselect_max_concurrent_requests: 4,
        reset_cache_if_needed: Arc::new(|_, _| {}),
        start_vmselect_server: Some(start_vmselect_server(4, Duration::from_secs(10))),
    });
    check_rpc(&vmselect_addr);

    check_limiter();

    esm_app_select::init(4, Duration::from_secs(10));
    let addrs = vec!["127.0.0.1:0".to_owned()];
    let handler = httpserver::handler(esm_app_select::request_handler);
    httpserver::serve(&addrs, handler, ServeOptions::default());
    let addr = httpserver::local_addr(&addrs[0]).unwrap().to_string();
    check_routes(&addr);
    check_canceled(&addr);
    httpserver::stop(&addrs).unwrap();
    assert_ne!(metric("vm_slow_queries_total"), "0");

    esm_app_select::stop();
    assert!(!call("GET", "/api/v1/labels", &[]).0);
    esm_app_storage::stop();
}
