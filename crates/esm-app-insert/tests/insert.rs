//! The HTTP routes and the ingestion protocols against a real storage.
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use esm_app_insert::{InitOptions, Promscrape};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_protocol::prompb::{Label, Sample, WriteRequest};
use esm_runtime::{clock, metrics};
use esm_storage::storage::block::Block;
use esm_storage::storage::metric_name::MetricName;
use support::{post, send, series};

struct Scraper(Arc<AtomicBool>);

impl Promscrape for Scraper {
    fn pending_scrape_configs(&self) -> i64 {
        2
    }
    fn write_human_readable_targets_status(&self, w: &mut ResponseWriter, _: &mut Request) {
        w.write_header(299);
    }
    fn write_service_discovery(&self, w: &mut ResponseWriter, _: &mut Request) {
        w.write_header(298);
    }
    fn write_api_v1_targets(&self, w: &mut ResponseWriter, state: &str, scrape_pool: &str) {
        use std::io::Write;
        write!(w, "{state}/{scrape_pool}").unwrap();
    }
    fn write_target_response(&self, _: &mut ResponseWriter, _: &mut Request) -> anyhow::Result<()> {
        anyhow::bail!("no such target")
    }
    fn write_config_data(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(b"global: {}\n");
    }
    fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn metrics_page() -> String {
    let mut page = String::new();
    metrics::write_prometheus(&mut page);
    page
}

fn native_body(timestamps: &[i64]) -> Vec<u8> {
    let mut mn = MetricName { metric_group: b"nat".to_vec(), ..MetricName::default() };
    mn.add_tag("k", "v");
    let mut name = Vec::new();
    mn.marshal(&mut name);
    let tsid = esm_storage::storage::tsid::Tsid::default();
    let values: Vec<i64> = timestamps.iter().map(|_| 7).collect();
    let mut block = Block::default();
    block.init(tsid, timestamps, &values, 0, 64);
    let mut data = Vec::new();
    block.marshal_portable(&mut data);
    let mut body = Vec::new();
    for t in [timestamps[0], *timestamps.last().unwrap()] {
        esm_encoding::encoding::marshal_int64(&mut body, t);
    }
    for frame in [name, data] {
        body.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        body.extend_from_slice(&frame);
    }
    body
}

#[test]
fn insert() {
    let stopped = Arc::new(AtomicBool::new(false));
    let scraper = Arc::clone(&stopped);
    let _dir = support::start(
        &["-maxLabelValueLen=16", "-reloadAuthKey=secret-key"],
        InitOptions { start_promscrape: Some(Box::new(move || Arc::new(Scraper(scraper)))) },
    );
    let now = clock::now_millis() / 1000 * 1000;
    let secs = now / 1000;

    // InfluxDB: tags are shared by the fields, the db and extra labels are added.
    let body = format!("m,host=a f1=1,f2=2 {}\nm,host=a,long=01234567890123456 f1=1 {}\n", now * 1_000_000, now);
    let res = post("/write?db=d&extra_label=x=y", body);
    assert_eq!((res.status, res.body.as_str()), (204, ""));
    let got = series("m_.*");
    assert_eq!(got.keys().collect::<Vec<_>>(), ["m_f1,db=d,host=a,x=y", "m_f2,db=d,host=a,x=y"]);
    assert_eq!(got["m_f2,db=d,host=a,x=y"], [(now, 2.0)]);

    let res = post("/influx/write", "bad line");
    assert_eq!(res.status, 400);
    assert!(res.body.contains("missing field value"), "{}", res.body);

    // Stream mode skips invalid lines.
    let res =
        send("POST", "/api/v2/write?precision=s", &[("Stream-Mode", "1")], format!("st v=1 {secs}\nbad\n").into());
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(series("st_v")["st_v"], [(now, 1.0)]);

    // Single-sample protocols.
    let res = post(&format!("/api/v1/import/prometheus/metrics/job/j?timestamp={now}"), "prom{a=\"b\"} 3\n");
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(series("prom")["prom,a=b,job=j"], [(now, 3.0)]);
    let res = send(
        "POST",
        "/api/v1/import/prometheus",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        format!("formbody 4 {now}\n").into(),
    );
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(series("formbody")["formbody"], [(now, 4.0)], "the body mustn't be read as a form");

    let res = post("/api/v1/import/csv?format=1:label:l,2:metric:csv,3:time:unix_s", format!("a,5,{secs}\n"));
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(series("csv")["csv,l=a"], [(now, 5.0)]);

    // Protocols with several samples per series.
    let body = format!(
        "{{\"metric\":{{\"__name__\":\"vmi\",\"k\":\"v\"}},\"values\":[1,2],\"timestamps\":[{now},{}]}}",
        now + 1
    );
    assert_eq!(post("/api/v1/import", body).status, 204);
    assert_eq!(series("vmi")["vmi,k=v"], [(now, 1.0), (now + 1, 2.0)]);

    let samples: Vec<Sample> =
        (0..100).map(|i| Sample { value: f64::from(i), timestamp: now + i64::from(i) }).collect();
    let mut wr = WriteRequest::default();
    wr.push_series(&[Label::new("__name__", "rw"), Label::new("job", "j")], &samples);
    let mut raw = Vec::new();
    wr.marshal_protobuf(&mut raw);
    let mut compressed = Vec::new();
    esm_encoding::snappy::encode(&mut compressed, &raw);
    let res = send("POST", "/api/v1/write", &[("Content-Encoding", "snappy")], compressed);
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(series("rw")["rw,job=j"].len(), 100);

    let res = post("/api/v1/import/native", native_body(&[now, now + 1]));
    assert_eq!(res.status, 204, "{}", res.body);
    assert_eq!(series("nat")["nat,k=v"], [(now, 7.0), (now + 1, 7.0)]);

    // What promscrape pushes.
    esm_app_insert::prompush::push(&wr);
    assert_eq!(series("rw")["rw,job=j"].len(), 200);

    let body = format!(r#"{{"series":[{{"metric":"dd","host":"h","points":[[{secs},1]],"tags":["host:x"]}}]}}"#);
    let res = post("/datadog/api/v1/series/", body);
    assert_eq!((res.status, res.body.as_str()), (202, r#"{"status":"ok"}"#));
    assert_eq!(series("dd")["dd,exported_host=x,host=h"], [(now, 1.0)]);

    // The other responses.
    let res = send("GET", "/query", &[], Vec::new());
    assert_eq!(res.content_type, "application/json");
    assert!(res.body.contains(r#""values":[["_internal"]]"#), "{}", res.body);
    assert_eq!(send("GET", "//influx/ping", &[], Vec::new()).status, 204);
    let res = send("GET", "/api/v1/write?get_vm_proto_version=1", &[], Vec::new());
    assert_eq!(res.body, "1");
    let res = post("/zabbixconnector/api/v1/history", "");
    assert_eq!(res.status, 200);
    let res = send("POST", "/opentelemetry/v1/metrics", &[("Content-Type", "application/json")], b"{}".to_vec());
    assert_eq!(res.status, 400);
    assert!(res.body.contains("json encoding isn't supported"), "{}", res.body);
    let headers = [
        ("Content-Type", "application/json"),
        ("X-Amz-Firehose-Protocol-Version", "1.0"),
        ("X-Amz-Firehose-Request-Id", "a\"b"),
    ];
    let res = send("POST", "/opentelemetry/v1/metrics", &headers, br#"{"requestId":"a","records":[]}"#.to_vec());
    assert!(res.body.starts_with(r#"{"requestId":"a\"b","timestamp":1"#), "{}", res.body);
    assert_eq!(post("/-/reload?authKey=wrong", "").status, 401);

    // Static files.
    let res = send("GET", "/prometheus/static/css/bootstrap.min.css", &[], Vec::new());
    assert_eq!((res.status, res.content_type.as_str()), (200, "text/css; charset=utf-8"));
    assert_eq!(send("GET", "/static/css", &[], Vec::new()).status, 301);
    assert_eq!(send("GET", "/static/nope", &[], Vec::new()).status, 404);

    // The pages of promscrape.
    let res = send("GET", "/ready", &[], Vec::new());
    assert_eq!(res.status, 425);
    assert!(res.body.contains("configs left: 2"), "{}", res.body);
    assert_eq!(send("GET", "/targets", &[], Vec::new()).status, 299);
    assert_eq!(send("GET", "/prometheus/service-discovery", &[], Vec::new()).status, 298);
    assert_eq!(send("GET", "/api/v1/targets?state=active&scrapePool=p", &[], Vec::new()).body, "active/p");
    assert_eq!(send("GET", "/target_response", &[], Vec::new()).status, 400);
    assert_eq!(send("GET", "/config", &[], Vec::new()).body, "global: {}\n");
    let res = send("GET", "/api/v1/status/config", &[], Vec::new());
    assert_eq!(res.body, r#"{"status":"success","data":{"yaml":"global: {}\n"}}"#);
    let mut r = Request::new("GET", "/api/v1/query").unwrap();
    assert!(!esm_app_insert::request_handler(&mut ResponseWriter::recorder(), &mut r));

    let page = metrics_page();
    for line in [
        "vm_rows_inserted_total{type=\"influx\"} 4",
        "vm_rows_inserted_total{type=\"promremotewrite\"} 100",
        "vm_rows_inserted_total{type=\"promscrape\"} 100",
        "vm_rows_ignored_total{reason=\"too_long_label_value\"} 1",
        "vm_http_request_errors_total{path=\"/influx/write\", protocol=\"influx\"} 1",
    ] {
        assert!(page.contains(line), "missing {line}");
    }

    support::stop();
    assert!(stopped.load(Ordering::Relaxed));
}
