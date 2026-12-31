//! A storage in a temporary directory with the insert layer on it. Flags and the storage are
//! process-wide, so every test binary has a single test.
#![allow(dead_code)]
use std::collections::BTreeMap;
use std::sync::Arc;

use esm_app_storage::storage;
use esm_http::httpserver::{Request, ResponseWriter};
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::block::Block;
use esm_storage::storage::metric_name::MetricName;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{SearchQuery, SearchTagFilter};
use esm_storage::tenant::Tenant;

pub fn start(flags: &[&str], opts: esm_app_insert::InitOptions) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut args = vec![format!("-storageDataPath={}", dir.path().to_str().unwrap())];
    args.extend(flags.iter().map(|f| f.to_string()));
    esm_runtime::flagutil::parse_args(args).unwrap();
    esm_app_storage::init(esm_app_storage::InitOptions {
        vmselect_max_concurrent_requests: 4,
        reset_cache_if_needed: Arc::new(|_, _| {}),
        start_vmselect_server: None,
    });
    esm_app_insert::init(opts);
    dir
}

pub fn stop() {
    esm_app_insert::stop();
    esm_app_storage::stop();
}

pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

pub fn send(method: &str, target: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Response {
    let mut w = ResponseWriter::recorder();
    let mut r = Request::new(method, target).unwrap();
    for (name, value) in headers {
        r = r.with_header(name, value);
    }
    let mut r = r.with_body(body);
    assert!(esm_app_insert::request_handler(&mut w, &mut r), "{target} isn't handled");
    Response {
        status: w.status(),
        content_type: w.headers().value("Content-Type").to_owned(),
        body: String::from_utf8_lossy(w.body()).into_owned(),
    }
}

pub fn post(target: &str, body: impl Into<Vec<u8>>) -> Response {
    send("POST", target, &[], body.into())
}

/// The stored series whose name matches `name`, as `name,key=value` with sorted keys.
pub fn series(name: &str) -> BTreeMap<String, Vec<(i64, f64)>> {
    let vms = storage();
    vms.debug_flush();
    let filter = SearchTagFilter { key: Vec::new(), value: name.into(), is_negative: false, is_regexp: true };
    let tr = TimeRange { min_timestamp: 0, max_timestamp: 4_000_000_000_000 };
    let sq = SearchQuery::new(Tenant {}, tr.min_timestamp, tr.max_timestamp, vec![vec![filter]], 0);
    let ctx = || Ok(());
    let qt = Tracer::new(false, format_args!(""));
    let mut series: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    let mut search = vms.get_search(&ctx, &qt, &sq).unwrap();
    let (mut mn, mut block) = (MetricName::default(), Block::default());
    while search.next_metric_block(&ctx).unwrap() {
        mn.unmarshal(search.metric_name()).unwrap();
        let mut tags: Vec<_> = mn.tags.iter().collect();
        tags.sort_by(|a, b| a.key.cmp(&b.key));
        let mut name = String::from_utf8_lossy(&mn.metric_group).into_owned();
        for t in tags {
            name += &format!(",{}={}", String::from_utf8_lossy(&t.key), String::from_utf8_lossy(&t.value));
        }
        search.block_ref().unwrap().must_read_block(&mut block);
        block.unmarshal_data().unwrap();
        let (mut timestamps, mut values) = (Vec::new(), Vec::new());
        block.append_rows_with_time_range_filter(&mut timestamps, &mut values, tr);
        series.entry(name).or_default().extend(timestamps.into_iter().zip(values));
    }
    drop(search);
    for rows in series.values_mut() {
        rows.sort_by_key(|r| r.0);
    }
    series
}
