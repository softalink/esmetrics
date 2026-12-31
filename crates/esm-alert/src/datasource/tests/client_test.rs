use std::io::Write;
use std::sync::atomic::{AtomicI32, Ordering};

use esm_gotemplate::time::{RFC3339, parse_rfc3339};
use esm_http::client::Client as Http;
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::promauth::{BasicAuthConfig, Config, Secret};
use esm_testutil::with_go_timeout;

use super::super::client::go_duration;
use super::super::flags::QUERY_TIMEOUT;
use super::*;
use crate::esmalertutil::AuthConfigOptions;
use crate::testutil::{TestServer, expect_error, lock_globals};

const VM_QUERY: &str = "vm_rows";
const QUERY_RENDER: &str = "constantLine(10)";
const VLOGS_QUERY: &str = "_time: 5m | stats by (foo) count() total";
const VLOGS_RANGE_QUERY: &str = "* | stats by (foo) count() total";

pub(super) fn auth_cfg() -> Arc<Config> {
    let basic_auth = BasicAuthConfig {
        username: "foo".to_owned(),
        password: Some(Secret("bar".to_owned())),
        ..BasicAuthConfig::default()
    };
    Arc::new(basic_auth.new_config(".").unwrap())
}

fn check_request(r: &Request, query: &str) {
    assert_eq!(r.method, "POST");
    assert_eq!(r.basic_auth(), Some(("foo".to_owned(), "bar".to_owned())));
    assert_eq!(r.query().get("query"), query);
}

fn check_time(r: &Request, param: &str) {
    parse_rfc3339(RFC3339, r.query().get(param)).unwrap();
}

fn params(kind: &str, interval_secs: u64) -> QuerierParams {
    let evaluation_interval = Duration::from_secs(interval_secs);
    QuerierParams { data_source_type: kind.to_owned(), evaluation_interval, ..QuerierParams::default() }
}

/// Compares the metrics ignoring the order of the labels.
#[track_caller]
fn metrics_equal(mut got: Vec<Metric>, mut want: Vec<Metric>) {
    got.iter_mut().chain(&mut want).for_each(|m| m.labels.sort());
    assert_eq!(got, want);
}

fn write(w: &mut ResponseWriter, s: &str) {
    w.write_all(s.as_bytes()).unwrap();
}

fn answer_instant_query(w: &mut ResponseWriter, r: &Request, c: i32) {
    match r.path() {
        "/api/v1/query" => {
            check_request(r, VM_QUERY);
            check_time(r, "time");
        }
        "/render" => {}
        "/select/logsql/stats_query" => {
            check_request(r, VLOGS_QUERY);
            check_time(r, "time");
        }
        path => panic!("{path} should not be called"),
    }
    match (r.path(), c) {
        ("/api/v1/query", 0) => w.write_header(500),
        ("/api/v1/query", 1) => write(w, "[]"),
        ("/api/v1/query", 2) => write(w, r#"{"status":"error", "errorType":"type:", "error":"some error msg"}"#),
        ("/api/v1/query", 3) => write(w, r#"{"status":"unknown"}"#),
        ("/api/v1/query", 4) => write(w, r#"{"status":"success","data":{"resultType":"vector"}}"#),
        ("/api/v1/query", 5) => write(
            w,
            r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"__name__":"vm_rows"},"values":[[1583786142,"13763"]]}]}}"#,
        ),
        ("/api/v1/query", 6) => write(
            w,
            r#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{"__name__":"vm_rows","foo":"bar"},"value":[1583786142,"13763"]},{"metric":{"__name__":"vm_requests","foo":"baz"},"value":[1583786140,"2000"]}]}}"#,
        ),
        ("/api/v1/query", 7) => {
            write(w, r#"{"status":"success","data":{"resultType":"scalar","result":[1583786142, "1"]}}"#)
        }
        ("/api/v1/query", 8) => write(
            w,
            r#"{"status":"success","data":{"resultType":"scalar","result":[1583786142, "1"]},"stats":{"seriesFetched": "42"}}"#,
        ),
        ("/api/v1/query", 9) => write(
            w,
            r#"{"status":"success", "isPartial":true, "data":{"resultType":"scalar","result":[1583786142, "1"]}}"#,
        ),
        ("/render", 10) => write(
            w,
            r#"[{"target":"constantLine(10)","tags":{"name":"constantLine(10)"},"datapoints":[[10,1611758343],[10,1611758373],[10,1611758403]]}]"#,
        ),
        ("/select/logsql/stats_query", 11) => write(w, "[]"),
        ("/select/logsql/stats_query", 12) => write(
            w,
            r#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{"__name__":"total","foo":"bar"},"value":[1583786142,"13763"]},{"metric":{"__name__":"total","foo":"baz"},"value":[1583786140,"2000"]}]}}"#,
        ),
        _ => {}
    }
}

#[test]
fn vm_instant_query() {
    let _lock = lock_globals();
    let c = AtomicI32::new(0);
    let srv = TestServer::new(move |w, r| answer_instant_query(w, r, c.fetch_add(1, Ordering::Relaxed)));
    let s = Client::new_prometheus(&srv.url, Some(auth_cfg()), false, Http::default());
    let ctx = Context::new();
    let pq = s.build_with_params(params("prometheus", 15));
    let ts = Time::now();

    expect_error(pq.query(&ctx, VM_QUERY, ts), "500"); // 0
    expect_error(pq.query(&ctx, VM_QUERY, ts), "error parsing response"); // 1
    expect_error(pq.query(&ctx, VM_QUERY, ts), "response error"); // 2
    expect_error(pq.query(&ctx, VM_QUERY, ts), "unknown response status"); // 3
    expect_error(pq.query(&ctx, VM_QUERY, ts), "unexpected end of JSON input"); // 4
    expect_error(pq.query(&ctx, VM_QUERY, ts), "unknown result type"); // 5

    let (res, _) = pq.query(&ctx, VM_QUERY, ts).unwrap(); // 6 - vector
    let want = vec![
        metric(&[("__name__", "vm_rows"), ("foo", "bar")], 1_583_786_142, 13763.0),
        metric(&[("__name__", "vm_requests"), ("foo", "baz")], 1_583_786_140, 2000.0),
    ];
    metrics_equal(res.data, want);

    let (res, _) = pq.query(&ctx, VM_QUERY, ts).unwrap(); // 7 - scalar
    let scalar = vec![metric(&[], 1_583_786_142, 1.0)];
    assert_eq!(res.data, scalar);
    assert_eq!(res.series_fetched, None);

    let (res, _) = pq.query(&ctx, VM_QUERY, ts).unwrap(); // 8 - scalar with stats
    assert_eq!(res.data, scalar);
    assert_eq!(res.series_fetched, Some(42));

    let (res, _) = pq.query(&ctx, VM_QUERY, ts).unwrap(); // 9
    assert_eq!(res.is_partial, Some(true));

    // test graphite
    let gq = s.build_with_params(params("graphite", 0));
    let (res, _) = gq.query(&ctx, QUERY_RENDER, ts).unwrap(); // 10 - graphite
    metrics_equal(res.data, vec![metric(&[("name", "constantLine(10)")], 1_611_758_403, 10.0)]);

    // test victorialogs
    let pq = s.build_with_params(params("vlogs", 15));
    expect_error(pq.query(&ctx, VLOGS_QUERY, ts), "error parsing response"); // 11
    let (res, _) = pq.query(&ctx, VLOGS_QUERY, ts).unwrap(); // 12
    let want = vec![
        metric(&[("stats_result", "total"), ("foo", "bar")], 1_583_786_142, 13763.0),
        metric(&[("stats_result", "total"), ("foo", "baz")], 1_583_786_140, 2000.0),
    ];
    metrics_equal(res.data, want);
}

#[test]
fn vm_instant_query_with_retry() {
    let _lock = lock_globals();
    let c = AtomicI32::new(0);
    let srv = TestServer::new(move |w, r| {
        assert_eq!(r.path(), "/api/v1/query");
        assert_eq!(r.query().get("query"), VM_QUERY);
        match c.fetch_add(1, Ordering::Relaxed) {
            0 => write(w, r#"{"status":"success","data":{"resultType":"scalar","result":[1583786142, "1"]}}"#),
            2 => write(w, r#"{"status":"success","data":{"resultType":"scalar","result":[1583786142, "2"]}}"#),
            1 | 3 | 4 => w.abort(),
            _ => {}
        }
    });
    let s = Client::new_prometheus(&srv.url, None, false, Http::default());
    let ctx = Context::new();
    let pq = s.build_with_params(params("prometheus", 0));
    let expect_value = |v: f64| {
        let (res, _) = pq.query(&ctx, VM_QUERY, Time::now()).unwrap();
        assert_eq!(res.data, [metric(&[], 1_583_786_142, v)]);
    };

    expect_value(1.0); // 0
    expect_value(2.0); // 1 - fail, 2 - retry
    expect_error(pq.query(&ctx, VM_QUERY, Time::now()), "EOF"); // 3, 4 - retries
}

fn answer_range_query(w: &mut ResponseWriter, r: &Request, c: i32) {
    let is_logs = r.path() == "/select/logsql/stats_query_range";
    assert!(is_logs || r.path() == "/api/v1/query_range", "{} should not be called", r.path());
    check_request(r, if is_logs { VLOGS_RANGE_QUERY } else { VM_QUERY });
    check_time(r, "start");
    check_time(r, "end");
    assert_eq!(r.query().get("step"), if is_logs { "60s" } else { "15s" });
    match (is_logs, c) {
        (false, 0) => write(
            w,
            r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"__name__":"vm_rows"},"values":[[1583786142,"13763"]]}]}}"#,
        ),
        (false, 1) => write(w, r#"{"status":"success","data":{"resultType":"vector","result":[1583786142, "1"]}}"#),
        (true, 2) => write(
            w,
            r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"__name__":"total"},"values":[[1583786142,"10"]]}]}}"#,
        ),
        _ => {}
    }
}

#[test]
fn vm_range_query() {
    let _lock = lock_globals();
    let c = AtomicI32::new(0);
    let srv = TestServer::new(move |w, r| answer_range_query(w, r, c.fetch_add(1, Ordering::Relaxed)));
    let s = Client::new_prometheus(&srv.url, Some(auth_cfg()), false, Http::default());
    let ctx = Context::new();
    let pq = s.build_with_params(params("prometheus", 15));

    expect_error(pq.query_range(&ctx, VM_QUERY, Time::now(), Time::default()), "is missing");
    expect_error(pq.query_range(&ctx, VM_QUERY, Time::default(), Time::now()), "is missing");

    let end = Time::now();
    let start = end - go_duration(Duration::from_secs(60));

    let res = pq.query_range(&ctx, VM_QUERY, start, end).unwrap(); // case 0
    assert_eq!(res.data, [metric(&[("__name__", "vm_rows")], 1_583_786_142, 13763.0)]);

    expect_error(pq.query_range(&ctx, VM_QUERY, start, end), "unexpected result type"); // case 1

    // test unsupported graphite
    let gq = s.build_with_params(params("graphite", 0));
    expect_error(gq.query_range(&ctx, QUERY_RENDER, start, end), "is not supported");

    // unsupported logsql
    let gq = s.build_with_params(params("vlogs", 60));
    expect_error(gq.query_range(&ctx, VLOGS_RANGE_QUERY, start, end), "is not supported");

    // supported logsql
    let gq = s.build_with_params(QuerierParams { apply_interval_as_time_filter: true, ..params("vlogs", 60) });
    let res = gq.query_range(&ctx, VLOGS_RANGE_QUERY, start, end).unwrap();
    assert_eq!(res.data, [metric(&[("stats_result", "total")], 1_583_786_142, 10.0)]);
}

#[test]
fn headers() {
    let _lock = lock_globals();
    let auth = |options: AuthConfigOptions| Some(Arc::new(options.new_config().unwrap()));
    let basic = || auth(AuthConfigOptions::default().with_basic_auth("foo", "", "bar", ""));
    // The URL is never requested. Go accepts an empty one.
    let client = |cfg| Client::new_prometheus("http://foo", cfg, false, Http::default());
    let request = |c: &Client| c.new_query_request(&Context::new(), "foo", Time::now()).unwrap();
    let credentials = |c: &Client| {
        let auth = request(c).headers.value("Authorization").to_owned();
        esm_http::httpserver::Request::new("GET", "/")
            .unwrap()
            .with_header("Authorization", &auth)
            .basic_auth()
            .unwrap()
    };
    let owned = |k: &str, v: &str| (k.to_owned(), v.to_owned());

    // basic auth
    assert_eq!(credentials(&client(basic())), owned("foo", "bar"));

    // bearer auth
    let c = client(auth(AuthConfigOptions::default().with_bearer("foo", "")));
    assert_eq!(request(&c).headers.value("Authorization"), "Bearer foo");

    // custom extraHeaders
    let mut c = client(None);
    c.extra_headers = vec![owned("Foo", "bar"), owned("Baz", "qux")];
    let r = request(&c);
    assert_eq!(r.headers.value("Foo"), "bar");
    assert_eq!(r.headers.value("Baz"), "qux");

    // custom header overrides basic auth
    let mut c = client(basic());
    c.extra_headers = vec![owned("Authorization", "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")];
    assert_eq!(credentials(&c), owned("Aladdin", "open sesame"));
}

#[test]
fn query_timeout() {
    let _lock = lock_globals();
    // The server sends response headers for a gzipped chunked response,
    // but never sends the body.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11940
    let srv = TestServer::new(|w, r| {
        w.set_header("Content-Encoding", "gzip");
        w.set_header("Content-Type", "application/json");
        w.write_header(200);
        w.flush().unwrap();
        let _ = r.cancel_channel().recv();
    });

    let f = |timeout_flag: Duration, interval: Duration, is_range: bool| {
        let _flag = QUERY_TIMEOUT.change(timeout_flag);
        let s = Client::new_prometheus(&srv.url, None, false, Http::default());
        let q = s.build_with_params(QuerierParams { evaluation_interval: interval, ..params("prometheus", 0) });
        let ctx = Context::new();
        let now = Time::now();
        let err = with_go_timeout(Duration::from_secs(10), || {
            if is_range {
                q.query_range(&ctx, VM_QUERY, now - go_duration(Duration::from_secs(3600)), now).unwrap_err()
            } else {
                q.query(&ctx, VM_QUERY, now).unwrap_err()
            }
        });
        let err = format!("{err:#}");
        assert!(err.contains("context deadline exceeded"), "{err}");
        assert!(err.contains("-datasource.queryTimeout"), "{err}");
    };
    let (short, hour) = (Duration::from_millis(100), Duration::from_secs(3600));

    // instant query with timeout from the evaluation interval
    f(Duration::ZERO, short, false);

    // instant query with explicit timeout
    f(short, hour, false);

    // range query with explicit timeout
    f(short, hour, true);
}

/// A series with a broken label must not fail the whole rule.
#[test]
fn invalid_utf8_is_replaced() {
    let body = b"{\"status\":\"success\",\"data\":{\"resultType\":\"vector\",\"result\":[{\"metric\":{\"a\":\"x\xffy\"},\"value\":[1,\"2\"]}]}}";
    let result = super::super::client_prom::parse_instant_response(&mut &body[..]).unwrap();
    assert_eq!(result.data[0].labels, [Label::new("a", "x\u{fffd}y")]);
}

/// The labels are those of Go, whose parsers differ in this.
#[test]
fn unpaired_surrogates_are_accepted() {
    use super::super::{client_graphite, client_prom};

    let body =
        r#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{"a":"x\ud800y"},"value":[1,"2"]}]}}"#;
    let result = client_prom::parse_instant_response(&mut body.as_bytes()).unwrap();
    assert_eq!(result.data[0].labels, [Label::new("a", "x\\ud800y")]);
    let body = r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"a":"x\ud800y"},"values":[[1,"2"]]}]}}"#;
    let result = client_prom::parse_range_response(&mut body.as_bytes()).unwrap();
    assert_eq!(result.data[0].labels, [Label::new("a", "x\u{fffd}y")]);
    let body = r#"[{"target":"t","tags":{"a":"x\ud800y"},"datapoints":[[1,2]]}]"#;
    let result = client_graphite::parse_response(&mut body.as_bytes()).unwrap();
    assert_eq!(result.data[0].labels, [Label::new("a", "x\u{fffd}y")]);
    let body = r#"{"status":"error","errorType":"x\ud800","error":"e"}"#;
    let err = client_prom::parse_instant_response(&mut body.as_bytes()).unwrap_err();
    assert!(format!("{err:#}").contains("response error \"x\u{fffd}\": e"), "{err:#}");
}
