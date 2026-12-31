//! The handlers over a real storage. The storage and the flags are process-wide, so this is the
//! only test of the binary.
use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use esm_app_select::netstorage::{NetStorage, init_tmp_blocks_dir};
use esm_app_select::prometheus::{self, StartTime, is_canceled};
use esm_app_storage::{InitOptions, Sample};
use esm_http::httpserver::{self, Request, ResponseWriter, ServeOptions};
use esm_promql::promql::rollup_result_cache;
use esm_runtime::flagutil;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::tenant::Tenant;

/// 2026-01-01T00:00:00Z
const START: i64 = 1_767_225_600_000;

fn add_series(name: &[u8], labels: &[(&[u8], &[u8])], samples: usize) {
    let mut buf = Vec::new();
    marshal_metric_name_raw(&mut buf, Tenant {}, labels.iter().copied());
    let sample = |i: usize| Sample { metric_group: name, timestamp: START + i as i64 * 1000, value: i as f64 / 2.0 };
    let vms = esm_app_storage::storage();
    vms.rows_inserter().unwrap().add(&buf, &(0..samples).map(sample).collect::<Vec<_>>());
}

/// Calls the handler of the path like the router does.
fn handle(ns: &Arc<NetStorage>, w: &mut ResponseWriter, r: &mut Request) -> anyhow::Result<()> {
    let start = StartTime::now();
    let path = r.path().to_owned();
    let trace = !r.form_value("trace").is_empty();
    let qt = Tracer::new(trace, format_args!("{path}"));
    match path.as_str() {
        "/api/v1/query" => prometheus::query_handler(ns, &qt, start, w, r),
        "/api/v1/query_range" => prometheus::query_range_handler(ns, &qt, start, w, r),
        "/api/v1/series" => prometheus::series_handler(ns, &qt, start, w, r),
        "/api/v1/series/count" => prometheus::series_count_handler(ns, start, w, r),
        "/api/v1/labels" => prometheus::labels_handler(ns, &qt, start, w, r),
        "/api/v1/label/a/values" => prometheus::label_values_handler(ns, &qt, start, "a", w, r),
        "/api/v1/metadata" => prometheus::metadata_handler(ns, &qt, start, w, r),
        "/api/v1/status/tsdb" => prometheus::tsdb_status_handler(ns, &qt, start, w, r),
        "/api/v1/export" => prometheus::export_handler(ns, start, w, r),
        "/api/v1/export/csv" => prometheus::export_csv_handler(ns, start, w, r),
        "/api/v1/export/native" => prometheus::export_native_handler(ns, start, w, r),
        "/federate" => prometheus::federate_handler(ns, start, w, r),
        "/delete" => prometheus::delete_handler(ns, start, r),
        "/expand-with-exprs" => {
            prometheus::expand_with_exprs(w, r);
            Ok(())
        }
        "/prettify-query" => {
            prometheus::prettify_query(w, r);
            Ok(())
        }
        _ => panic!("unexpected path {path}"),
    }
}

fn get_bytes(ns: &Arc<NetStorage>, target: &str) -> Vec<u8> {
    let mut w = ResponseWriter::recorder();
    handle(ns, &mut w, &mut Request::new("GET", target).unwrap()).unwrap_or_else(|e| panic!("{target}: {e:#}"));
    w.body().to_vec()
}

fn get(ns: &Arc<NetStorage>, target: &str) -> String {
    String::from_utf8(get_bytes(ns, target)).unwrap()
}

fn get_err(ns: &Arc<NetStorage>, target: &str) -> String {
    let mut w = ResponseWriter::recorder();
    format!("{:#}", handle(ns, &mut w, &mut Request::new("GET", target).unwrap()).unwrap_err())
}

fn check_queries(ns: &Arc<NetStorage>) {
    let without_duration = |s: String| {
        let (head, tail) = s.rsplit_once("\"executionTimeMsec\":").unwrap();
        format!("{head}{}", tail.trim_start_matches(|c: char| c.is_ascii_digit()))
    };
    let metric = r#"{"metric":{"__name__":"foo","a":"b"}"#;
    let got =
        without_duration(get(ns, "/api/v1/query_range?query=foo&start=1767225600&end=1767225602&step=1&nocache=1"));
    let values = r#""values":[[1767225600,"0"],[1767225601,"0.5"],[1767225602,"1"]]"#;
    let stats = r#""stats":{"seriesFetched": "1",}}"#;
    let head = r#"{"status":"success","data":{"resultType":"#;
    assert_eq!(got, format!(r#"{head}"matrix","result":[{metric},{values}}}]}},{stats}"#));
    let got = without_duration(get(ns, "/api/v1/query?query=foo&time=1767225602.5"));
    assert_eq!(got, format!(r#"{head}"vector","result":[{metric},"value":[1767225602.5,"1"]}}]}},{stats}"#));
    let got = get(ns, "/api/v1/query?query=foo[2s]&time=1767225602");
    assert_eq!(
        got,
        format!(r#"{head}"matrix","result":[{metric},"values":[[1767225601,"0.5"],[1767225602,"1"]]}}]}}}}"#)
    );
    let got = get(ns, "/api/v1/query?query=foo[1s:1s]&time=1767225602&nocache=1");
    assert!(got.contains(r#""values":[[1767225601,"0.5"],[1767225602,"1"]]"#), "{got}");
    let got = get(ns, "/api/v1/query?query=foo&time=1767225602&trace=1");
    assert!(got.contains(r#""trace":{"duration_msec":"#) && got.contains("worker #0"), "{got}");
    assert!(!got.contains("missing Tracer.Done()"), "{got}");

    assert_eq!(get_err(ns, "/api/v1/query"), "missing `query` arg");
    let got = get_err(ns, "/api/v1/query_range?query=foo&start=1&end=2000000000&step=1");
    assert!(got.ends_with("(see -search.maxPointsPerTimeseries command-line flag)"), "{got}");
    let got = get_err(ns, &format!("/api/v1/query?query={}", "x".repeat(20_000)));
    assert_eq!(got, "too long query; got 20000 bytes; mustn't exceed `-search.maxQueryLen=16384` bytes");
}

fn check_exports(ns: &Arc<NetStorage>) {
    let range = "match[]=foo&start=1767225600&end=1767225602";
    let line = "{\"metric\":{\"__name__\":\"foo\",\"a\":\"b\"},\"values\":[0,0.5,1],\"timestamps\":[1767225600000,1767225601000,1767225602000]}\n";
    for reduce_mem_usage in 0..2 {
        let args = format!("{range}&reduce_mem_usage={reduce_mem_usage}");
        assert_eq!(get(ns, &format!("/api/v1/export?{args}")), line);
        let got = get(ns, &format!("/api/v1/export?{args}&format=prometheus&max_rows_per_line=1"));
        assert_eq!(got, "foo{a=\"b\"} 0 1767225600000\nfoo{a=\"b\"} 0.5 1767225601000\nfoo{a=\"b\"} 1 1767225602000\n");
        let got = get(ns, &format!("/api/v1/export/csv?{args}&format=a,__value__"));
        assert_eq!(got, "a,__value__\nb,0\nb,0.5\nb,1\n");
    }
    let got = get(ns, &format!("/api/v1/export?{range}&max_rows_per_line=2"));
    assert_eq!(got.lines().count(), 2);
    assert!(get_err(ns, &format!("/api/v1/export/csv?{range}")).starts_with("missing `format` arg"));
    let got = get_bytes(ns, &format!("/api/v1/export/native?{range}"));
    let name_len = u32::from_be_bytes(got[16..20].try_into().unwrap()) as usize;
    assert_eq!(&got[20..20 + name_len], b"foo\x01a\x01b\x01");
    let block_len = u32::from_be_bytes(got[20 + name_len..24 + name_len].try_into().unwrap()) as usize;
    assert_eq!(got.len(), 24 + name_len + block_len);
    assert_eq!(get(ns, &format!("/federate?{range}")), "foo{a=\"b\"} 1 1767225602000\n");

    // Every series is exported once.
    let got = get(ns, "/api/v1/export?match[]=m&format=promapi&start=1767225600&end=1767225660");
    assert_eq!(got.matches(r#"{"metric":"#).count(), 200);
    assert!(got.ends_with("]}]}}"), "{got}");
    assert_eq!(got.matches("},{\"metric\"").count(), 199);
}

fn check_metadata(ns: &Arc<NetStorage>) {
    let range = "match[]=foo&start=1767225600&end=1767225602";
    let success = |data: &str| format!(r#"{{"status":"success","data":{data}}}"#);
    assert_eq!(get(ns, &format!("/api/v1/labels?{range}")), success(r#"["__name__","a"]"#));
    assert_eq!(get(ns, &format!("/api/v1/label/a/values?{range}")), success(r#"["b"]"#));
    assert_eq!(get(ns, &format!("/api/v1/series?{range}")), success(r#"[{"__name__":"foo","a":"b"}]"#));
    assert_eq!(get(ns, "/api/v1/series/count"), success("[201]"));
    assert_eq!(get(ns, "/api/v1/metadata"), success(" {}"));
    assert!(get(ns, "/api/v1/metadata?trace=1").contains(r#""message":""#));
    let got = get(ns, "/api/v1/status/tsdb?date=2026-01-01&topN=1&focusLabel=a");
    assert!(got.starts_with(r#"{"status":"success","data":{"totalSeries":201,"totalLabelValuePairs":402,"#), "{got}");
    assert!(got.contains(r#""seriesCountByFocusLabelValue":[{"name":"b","value":1}]"#), "{got}");

    assert_eq!(get(ns, "/prettify-query?query=a%2Bb"), "{\"status\": \"success\", \"query\": \"a + b\"}");
    let got = get(ns, "/expand-with-exprs?format=json&query=WITH(x=a)x");
    assert_eq!(got, r#"{"status": "success","expr":"a"}"#);
    let got = get(ns, "/expand-with-exprs?query=a{b='<'}");
    assert!(got.contains(r#"readonly="readonly">a{b=&quot;&lt;&quot;}</textarea>"#), "{got}");
}

/// A query stops soon after its client disconnects.
fn check_disconnect(ns: &Arc<NetStorage>) {
    let addrs = ["127.0.0.1:0".to_owned()];
    let (tx, rx) = std::sync::mpsc::channel();
    let server_ns = Arc::clone(ns);
    let handler = move |w: &mut ResponseWriter, r: &mut Request| {
        let start = Instant::now();
        let result = handle(&server_ns, w, r);
        let _ = tx.send((result, start.elapsed()));
        true
    };
    httpserver::serve(&addrs, httpserver::handler(handler), ServeOptions::default());
    let addr = httpserver::local_addr(&addrs[0]).unwrap();
    // It takes many seconds.
    let query = "quantile_over_time(0.5,m[2h])&start=1767225600&end=1767245600&step=2&nocache=1";
    let mut conn = TcpStream::connect(addr).unwrap();
    write!(conn, "GET /api/v1/query_range?query={query} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(rx.try_recv().is_err(), "the query is too fast for the test");
    drop(conn);
    let (result, elapsed) = rx.recv_timeout(Duration::from_secs(25)).unwrap();
    let err = result.unwrap_err();
    assert!(is_canceled(&err), "unexpected error after {elapsed:?}: {err:#}");
    httpserver::stop(&addrs).unwrap();
}

#[test]
fn handlers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    flagutil::parse_args([format!("-storageDataPath={path}"), "-retentionPeriod=100y".to_owned()]).unwrap();
    esm_app_storage::init(InitOptions {
        vmselect_max_concurrent_requests: 4,
        reset_cache_if_needed: Arc::new(|_, _| {}),
        start_vmselect_server: None,
    });
    init_tmp_blocks_dir(&format!("{path}/tmp"));
    rollup_result_cache::init_rollup_result_cache("");
    add_series(b"foo", &[(b"a", b"b")], 100);
    for i in 0..200 {
        add_series(b"m", &[(b"i", i.to_string().as_bytes())], 20_000);
    }
    esm_app_storage::debug_flush();

    let ns = Arc::new(NetStorage::new(esm_app_storage::storage()));
    check_queries(&ns);
    check_exports(&ns);
    check_metadata(&ns);
    check_disconnect(&ns);

    assert!(get_err(&ns, "/delete?match[]=foo&start=1").starts_with("delete API does not support"));
    assert_eq!(get(&ns, "/delete?match[]=foo"), "");
    assert_eq!(get(&ns, "/api/v1/export?match[]=foo&start=1767225600&end=1767225602"), "");
    drop(ns);
    esm_app_storage::stop();
}
