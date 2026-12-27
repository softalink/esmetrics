//! The Rust side of `tools/tenant_format/exchange.py`, which passes a data dir between Go's vmstorage and this port.
//!
//! Usage: `exchange <data dir> add <rows.json>`, `exchange <data dir> delete <account id> <project id> <label> <value>`
//! or `exchange <data dir> dump`.
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use vm_runtime::querytracer::Tracer;
use vm_storage_cluster::storage::block::Block;
use vm_storage_cluster::storage::metric_name::{MetricName, marshal_metric_name_raw};
use vm_storage_cluster::storage::partition::CancelCheck;
use vm_storage_cluster::storage::tag_filters::TagFilters;
use vm_storage_cluster::storage::time::{MSEC_PER_DAY, TimeRange};
use vm_storage_cluster::storage::{MetricRow, Metrics, OpenOptions, Search, Storage};
use vm_storage_cluster::tenant::Tenant;

const NO_DEADLINE: CancelCheck<'static> = &|| Ok(());
const NO_LIMIT: usize = 1_000_000;

fn no_trace() -> Tracer {
    Tracer::new(false, format_args!(""))
}

fn new_series_created(s: &Storage) -> u64 {
    let mut m = Metrics::default();
    s.update_metrics(&mut m);
    m.new_timeseries_created
}

fn tag_filters(tenant: Tenant, key: &str, value: &str, is_regexp: bool) -> [Arc<TagFilters>; 1] {
    let mut tfs = TagFilters::new(tenant);
    tfs.add(key.as_bytes(), value.as_bytes(), false, is_regexp).unwrap();
    [Arc::new(tfs)]
}

/// Adds rows in the form `[account id, project id, {label: value}, timestamp, value]`.
fn add(s: &Storage, path: &str) -> Value {
    let rows: Vec<(u32, u32, BTreeMap<String, String>, i64, f64)> =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let to_row =
        |(account_id, project_id, labels, timestamp, value): &(u32, u32, BTreeMap<String, String>, i64, f64)| {
            let tenant = Tenant { account_id: *account_id, project_id: *project_id };
            let mut metric_name_raw = Vec::new();
            let labels = labels.iter().map(|(name, value)| (name.as_bytes(), value.as_bytes()));
            marshal_metric_name_raw(&mut metric_name_raw, tenant, labels);
            MetricRow { metric_name_raw, timestamp: *timestamp, value: *value }
        };
    s.add_rows(&rows.iter().map(to_row).collect::<Vec<_>>(), 64);
    json!({"new_series": new_series_created(s)})
}

fn strings(items: Vec<Vec<u8>>) -> Vec<String> {
    let mut items: Vec<_> = items.into_iter().map(|item| String::from_utf8(item).unwrap()).collect();
    items.sort_unstable();
    items
}

fn dump_tenant(s: &Storage, tenant: Tenant, tr: TimeRange) -> Value {
    let qt = &no_trace();
    let all = tag_filters(tenant, "", ".*", true);
    let mut samples: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    let mut search = Search::new(NO_DEADLINE, qt, s, &all, tr, NO_LIMIT).unwrap();
    while search.next_metric_block(NO_DEADLINE).unwrap() {
        let mut b = Block::default();
        search.block_ref().unwrap().must_read_block(&mut b);
        b.unmarshal_data().unwrap();
        let (mut timestamps, mut values) = (Vec::new(), Vec::new());
        b.append_rows_with_time_range_filter(&mut timestamps, &mut values, tr);
        let mut mn = MetricName::default();
        mn.unmarshal(search.metric_name()).unwrap();
        assert_eq!(mn.tenant, tenant);
        let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
        let mut labels: BTreeMap<_, _> = mn.tags.iter().map(|tag| (text(&tag.key), text(&tag.value))).collect();
        labels.insert("__name__".to_owned(), text(&mn.metric_group));
        samples.entry(json!(labels).to_string()).or_default().extend(timestamps.into_iter().zip(values));
    }
    drop(search);
    samples.values_mut().for_each(|samples| samples.sort_by(|a, b| a.partial_cmp(b).unwrap()));
    let label_names = s.search_label_names(NO_DEADLINE, qt, tenant, &[], tr, NO_LIMIT, NO_LIMIT).unwrap();
    let hosts = s.search_label_values(NO_DEADLINE, qt, tenant, b"host", &[], tr, NO_LIMIT, NO_LIMIT).unwrap();
    let paths = s.search_graphite_paths(NO_DEADLINE, qt, tenant, tr, b"*.*", NO_LIMIT).unwrap();
    let date = (tr.max_timestamp / MSEC_PER_DAY) as u64;
    let status = s.get_tsdb_status(NO_DEADLINE, qt, tenant, &[], date, b"", 1000, NO_LIMIT).unwrap();
    let stats = s.get_metric_names_stats(Some(tenant), NO_LIMIT, None, "").records;
    let requests: BTreeMap<_, _> =
        stats.iter().map(|r| (String::from_utf8(r.metric_name.clone()).unwrap(), r.requests_count)).collect();
    json!({
        "samples": samples,
        "label_names": strings(label_names),
        "hosts": strings(hosts),
        "graphite_paths": strings(paths),
        "series_today": status.total_series,
        "requests": requests,
        "hour_ids": s.curr_hour_metric_ids().by_tenant.0.get(&tenant).map_or(0, |ids| ids.len()),
    })
}

fn dump(s: &Storage) -> Value {
    let now = vm_runtime::clock::now_millis();
    let tr = TimeRange { min_timestamp: now - 300 * MSEC_PER_DAY, max_timestamp: now };
    let tenants = s.search_tenants(NO_DEADLINE, &no_trace(), tr).unwrap();
    let to_item = |t: &Tenant| (format!("{}:{}", t.account_id, t.project_id), dump_tenant(s, *t, tr));
    json!(tenants.iter().map(to_item).collect::<BTreeMap<_, _>>())
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let opts = OpenOptions {
        retention: std::time::Duration::from_secs(100 * 365 * 24 * 3600),
        track_metric_names_stats: true,
        disable_per_day_index: std::env::var("DISABLE_PER_DAY_INDEX").is_ok_and(|v| v == "true"),
        ..OpenOptions::default()
    };
    let s = Storage::must_open(args[0], opts);
    let result = match args[1..] {
        ["add", path] => add(&s, path),
        ["delete", account_id, project_id, label, value] => {
            let tenant = Tenant { account_id: account_id.parse().unwrap(), project_id: project_id.parse().unwrap() };
            let tfss = tag_filters(tenant, label, value, false);
            json!({"deleted": s.delete_series(NO_DEADLINE, &no_trace(), &tfss, NO_LIMIT).unwrap()})
        }
        ["dump"] => dump(&s),
        _ => panic!("unexpected args: {args:?}"),
    };
    s.debug_flush();
    s.must_close();
    println!("{result}");
}
