//! The round trip of every RPC.
use std::sync::Arc;

use esm_storage::storage::index_db::{TopHeapEntry, TsdbStatus};
use esm_storage::storage::metricnamestats::{StatRecord, StatsResult};
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, TenantToken};

use super::*;

#[test]
fn search_metric_names_v3() {
    let (api, s, c) = start_fake();
    let f = |want: &[&str], want_err: &'static str| {
        api.reset(Reply { names: strings(want), err: want_err, ..Default::default() });
        let sq = new_search_query();

        c.write_rpc_name("searchMetricNames_v3", 1);
        c.write_search_query(&sq);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        assert_eq!(api.got.lock().sq.as_ref(), Some(&sq));
        if !want_err.is_empty() {
            // The error is followed by the trace only.
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_u64(), want.len() as u64, "unexpected number of metric names");
        let got: Vec<Vec<u8>> = (0..want.len()).map(|_| c.read_bytes()).collect();
        assert_eq!(got, strings(want));
        c.read_empty_trace();
    };

    // Several RPCs can be executed on a single connection, including ones returning an error.
    f(&[], "");
    f(&["m1"], "");
    f(&["m1", "m2"], "");
    f(&[], "test error");
    f(&["m1", "m2", "m3"], "");
    c.close();
    s.must_stop();
}

#[test]
fn search_v7() {
    let (api, s, c) = start_fake();
    let f = |want: &[&str], want_err: &'static str| {
        api.reset(Reply { blocks: strings(want), err: want_err, ..Default::default() });
        let sq = new_search_query();

        c.write_rpc_name("search_v7", 1);
        c.write_search_query(&sq);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        assert_eq!(api.got.lock().sq.as_ref(), Some(&sq));
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_list(), strings(want), "unexpected blocks");
        c.read_empty_trace();
        assert!(api.got.lock().closed, "block iterator must be closed");
    };

    f(&[], "");
    f(&["block1"], "");
    f(&["block1", "block2"], "");
    f(&[], "test error");
    f(&["block1", "block2", "block3"], "");
    c.close();
    s.must_stop();
}

#[test]
fn label_values_v5() {
    let (api, s, c) = start_fake();
    let f = |want: &[&str], want_err: &'static str| {
        api.reset(Reply { names: strings(want), err: want_err, ..Default::default() });
        let sq = new_search_query();

        c.write_rpc_name("labelValues_v5", 1);
        c.write_bytes(b"label1");
        c.write_search_query(&sq);
        c.write_u32(100);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!(got.sq.as_ref(), Some(&sq));
            assert_eq!(got.label_name, b"label1");
            assert_eq!(got.limit, 100);
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_list(), strings(want), "unexpected label values");
        c.read_empty_trace();
    };

    f(&[], "");
    f(&["v1"], "");
    f(&["v1", "v2"], "");
    f(&[], "test error");
    f(&["v1", "v2", "v3"], "");
    c.close();
    s.must_stop();
}

#[test]
fn tag_value_suffixes_v4() {
    let (api, s, c) = start_fake();
    let f = |want: &[&str], want_err: &'static str| {
        api.reset(Reply { names: strings(want), err: want_err, ..Default::default() });

        c.write_rpc_name("tagValueSuffixes_v4", 1);
        c.write_u32(12);
        c.write_u32(34);
        c.write_u64(123456789);
        c.write_u64(987654321);
        c.write_bytes(b"key1");
        c.write_bytes(b"prefix.");
        c.write(b".");
        c.write_u32(100);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!((got.account_id, got.project_id), (12, 34));
            assert_eq!(got.tr, TimeRange { min_timestamp: 123456789, max_timestamp: 987654321 });
            assert_eq!(got.label_name, b"key1");
            assert_eq!(got.tag_value_prefix, b"prefix.");
            assert_eq!(got.delimiter, b'.');
            assert_eq!(got.limit, 100);
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        let n = c.read_u64();
        let got: Vec<Vec<u8>> = (0..n).map(|_| c.read_bytes()).collect();
        assert_eq!(got, strings(want), "unexpected suffixes");
        c.read_empty_trace();
    };

    f(&[], "");
    f(&["s1"], "");
    f(&["", "s1", "s2"], "");
    f(&[], "test error");
    f(&["s1", "s2", "s3"], "");
    c.close();
    s.must_stop();
}

#[test]
fn label_names_v5() {
    let (api, s, c) = start_fake();
    let f = |want: &[&str], want_err: &'static str| {
        api.reset(Reply { names: strings(want), err: want_err, ..Default::default() });
        let sq = new_search_query();

        c.write_rpc_name("labelNames_v5", 1);
        c.write_search_query(&sq);
        c.write_u32(100);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!(got.sq.as_ref(), Some(&sq));
            assert_eq!(got.limit, 100);
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_list(), strings(want), "unexpected label names");
        c.read_empty_trace();
    };

    f(&[], "");
    f(&["l1"], "");
    f(&["l1", "l2"], "");
    f(&[], "test error");
    f(&["l1", "l2", "l3"], "");
    c.close();
    s.must_stop();
}

#[test]
fn series_count_v4() {
    let (api, s, c) = start_fake();
    let f = |want: u64, want_err: &'static str| {
        api.reset(Reply { n: want, err: want_err, ..Default::default() });

        c.write_rpc_name("seriesCount_v4", 1);
        c.write_u32(12);
        c.write_u32(34);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!((got.account_id, got.project_id), (12, 34), "unexpected tenant");
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_u64(), want, "unexpected series count");
        c.read_empty_trace();
    };

    f(0, "");
    f(123, "");
    f(0, "test error");
    f(456, "");
    c.close();
    s.must_stop();
}

fn top_heap_entries(entries: &[(&str, u64)]) -> Vec<TopHeapEntry> {
    entries.iter().map(|&(name, count)| TopHeapEntry { name: name.into(), count }).collect()
}

fn stat_record(name: &str, requests_count: u64, last_request_ts: u64) -> StatRecord {
    StatRecord { metric_name: name.into(), requests_count, last_request_ts }
}

fn read_top_heap_entries(c: &Client) -> Vec<TopHeapEntry> {
    let n = c.read_u64();
    (0..n).map(|_| TopHeapEntry { name: c.read_bytes(), count: c.read_u64() }).collect()
}

fn read_stat_records(c: &Client) -> Vec<StatRecord> {
    let n = c.read_u64();
    (0..n)
        .map(|_| {
            let metric_name = c.read_bytes();
            let last_request_ts = c.read_u64();
            StatRecord { metric_name, last_request_ts, requests_count: c.read_u64() }
        })
        .collect()
}

#[test]
fn tsdb_status_v6() {
    let (api, s, c) = start_fake();
    let f = |want: TsdbStatus, want_err: &'static str| {
        api.reset(Reply { status: want.clone(), err: want_err, ..Default::default() });
        let sq = new_search_query();

        c.write_rpc_name("tsdbStatus_v6", 1);
        c.write_search_query(&sq);
        c.write_bytes(b"label1");
        c.write_u32(10);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!(got.sq.as_ref(), Some(&sq));
            assert_eq!(got.label_name, b"label1");
            assert_eq!(got.limit, 10);
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        let got = TsdbStatus {
            total_series: c.read_u64(),
            total_label_value_pairs: c.read_u64(),
            series_count_by_metric_name: read_top_heap_entries(&c),
            series_count_by_label_name: read_top_heap_entries(&c),
            series_count_by_focus_label_value: read_top_heap_entries(&c),
            series_count_by_label_value_pair: read_top_heap_entries(&c),
            label_value_count_by_label_name: read_top_heap_entries(&c),
            series_query_stats_by_metric_name: read_stat_records(&c),
        };
        // `TsdbStatus` has no `PartialEq`; the `Debug` text shows every field.
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "unexpected status");
        c.read_empty_trace();
    };

    f(TsdbStatus::default(), "");
    f(
        TsdbStatus {
            total_series: 100,
            total_label_value_pairs: 200,
            series_count_by_metric_name: top_heap_entries(&[("m1", 1), ("m2", 2)]),
            series_count_by_label_name: top_heap_entries(&[("l1", 3)]),
            series_count_by_focus_label_value: top_heap_entries(&[("v1", 4)]),
            series_count_by_label_value_pair: top_heap_entries(&[("l1=v1", 5)]),
            label_value_count_by_label_name: top_heap_entries(&[("l1", 6)]),
            series_query_stats_by_metric_name: vec![stat_record("m1", 7, 8)],
        },
        "",
    );
    f(TsdbStatus::default(), "test error");
    f(TsdbStatus { total_series: 1, ..Default::default() }, "");
    c.close();
    s.must_stop();
}

#[test]
fn delete_series_v5() {
    let (api, s, c) = start_fake();
    let f = |want: u64, want_err: &'static str| {
        api.reset(Reply { n: want, err: want_err, ..Default::default() });
        let sq = new_search_query();

        c.write_rpc_name("deleteSeries_v5", 1);
        c.write_search_query(&sq);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        assert_eq!(api.got.lock().sq.as_ref(), Some(&sq));
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_u64(), want, "unexpected deleted count");
        c.read_empty_trace();
    };

    f(0, "");
    f(123, "");
    f(0, "test error");
    f(456, "");
    c.close();
    s.must_stop();
}

#[test]
fn register_metric_names_v3() {
    let (api, s, c) = start_fake();
    let f = |mrs: &[(&str, i64)], want_err: &'static str| {
        api.reset(Reply { err: want_err, ..Default::default() });
        let mrs: Vec<MetricRow> = mrs
            .iter()
            .map(|&(name, timestamp)| MetricRow { metric_name_raw: name.into(), timestamp, value: 0.0 })
            .collect();

        c.write_rpc_name("registerMetricNames_v3", 1);
        c.write_u64(mrs.len() as u64);
        for mr in &mrs {
            c.write_bytes(&mr.metric_name_raw);
            c.write_u64(mr.timestamp as u64);
        }
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        assert_eq!(api.got.lock().mrs, mrs, "unexpected metric rows");
        c.read_empty_trace();
    };

    f(&[], "");
    f(&[("m1", 123)], "");
    f(&[("m1", 123)], "test error");
    f(&[("m1", 123), ("m2", 456)], "");
    c.close();
    s.must_stop();
}

#[test]
fn tenants_v1() {
    let (api, s, c) = start_fake();
    let f = |want: &[&str], want_err: &'static str| {
        let tenants = want.iter().map(ToString::to_string).collect();
        api.reset(Reply { tenants, err: want_err, ..Default::default() });

        c.write_rpc_name("tenants_v1", 1);
        c.write_u64(123456789);
        c.write_u64(987654321);
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        let want_tr = TimeRange { min_timestamp: 123456789, max_timestamp: 987654321 };
        assert_eq!(api.got.lock().tr, want_tr, "unexpected time range");
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        assert_eq!(c.read_list(), strings(want), "unexpected tenants");
        c.read_empty_trace();
    };

    f(&[], "");
    f(&["1:2"], "");
    f(&["1:2", "3:4"], "");
    f(&[], "test error");
    f(&["1:2", "3:4", "5:6"], "");
    c.close();
    s.must_stop();
}

fn write_tenant(c: &Client, tt: Option<TenantToken>) {
    c.write_bool(tt.is_some());
    if let Some(tt) = tt {
        c.write_u32(tt.account_id);
        c.write_u32(tt.project_id);
    }
}

const TENANT: TenantToken = TenantToken { account_id: 12, project_id: 34 };

#[test]
fn metric_names_usage_stats_v1() {
    let (api, s, c) = start_fake();
    let f = |tt: Option<TenantToken>, want: StatsResult, want_err: &'static str| {
        api.reset(Reply { stats: want.clone(), err: want_err, ..Default::default() });

        c.write_rpc_name("metricNamesUsageStats_v1", 1);
        write_tenant(&c, tt);
        c.write_u32(100);
        c.write_i64(5);
        c.write_bytes(b"m*");
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!(got.tt, tt, "unexpected tenant token");
            assert_eq!((got.limit, got.le, got.label_name.as_slice()), (100, 5, &b"m*"[..]));
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        let got = StatsResult {
            collected_since_ts: c.read_u64(),
            total_records: c.read_u64(),
            current_size_bytes: c.read_u64(),
            max_size_bytes: c.read_u64(),
            records: read_stat_records(&c),
        };
        assert_eq!(got, want, "unexpected result");
        c.read_empty_trace();
    };

    let result = StatsResult {
        collected_since_ts: 1,
        total_records: 2,
        max_size_bytes: 3,
        current_size_bytes: 4,
        records: vec![stat_record("m1", 5, 6), stat_record("m2", 7, 8)],
    };
    f(None, StatsResult::default(), "");
    f(None, result.clone(), "");
    f(Some(TENANT), result.clone(), "");
    f(None, StatsResult::default(), "test error");
    f(Some(TENANT), result, "");
    c.close();
    s.must_stop();
}

#[test]
fn reset_metric_names_stats_v1() {
    let (api, s, c) = start_fake();
    for i in 0..3 {
        c.write_rpc_name("resetMetricNamesStats_v1", 1);
        c.read_empty_trace();
        assert_eq!(api.got.lock().calls, i + 1, "unexpected number of API calls");
    }
    c.close();
    s.must_stop();
}

#[test]
fn search_metadata_v1() {
    let (api, s, c) = start_fake();
    let f = |tt: Option<TenantToken>, want: &[Arc<metricsmetadata::Row>], want_err: &'static str| {
        api.reset(Reply { rows: want.to_vec(), err: want_err, ..Default::default() });

        c.write_rpc_name("searchMetadata_v1", 1);
        write_tenant(&c, tt);
        c.write_u32(100);
        c.write_bytes(b"metric1");
        assert_eq!(c.read_string(), want_err, "unexpected remote error");
        {
            let got = api.got.lock();
            assert_eq!(got.tt, tt, "unexpected tenant token");
            assert_eq!((got.limit, got.label_name.as_slice()), (100, &b"metric1"[..]));
        }
        if !want_err.is_empty() {
            c.read_empty_trace();
            return;
        }
        let n = c.read_u64();
        let got: Vec<Arc<metricsmetadata::Row>> = (0..n)
            .map(|_| {
                let data = c.read_bytes();
                let (row, tail) = metricsmetadata::Row::unmarshal(&data).expect("cannot unmarshal metadata row");
                assert!(tail.is_empty(), "unexpected non-empty tail: {tail:?}");
                Arc::new(row)
            })
            .collect();
        assert_eq!(got, want, "unexpected rows");
        c.read_empty_trace();
    };

    // The types are `prompb.MetricTypeCounter` and `prompb.MetricTypeGauge`.
    let rows = [
        Arc::new(metricsmetadata::Row {
            metric_family_name: b"metric1".to_vec(),
            help: b"help1".to_vec(),
            unit: b"seconds".to_vec(),
            account_id: 12,
            project_id: 34,
            metric_type: 1,
        }),
        Arc::new(metricsmetadata::Row {
            metric_family_name: b"metric2".to_vec(),
            help: b"help2".to_vec(),
            unit: b"bytes".to_vec(),
            account_id: 0,
            project_id: 0,
            metric_type: 2,
        }),
    ];
    f(None, &[], "");
    f(None, &rows, "");
    f(Some(TENANT), &rows[..1], "");
    f(None, &[], "test error");
    f(Some(TENANT), &rows, "");
    c.close();
    s.must_stop();
}

/// Go's `vm_vmselect_conns` is a counter which goes up and down.
#[test]
fn conns_metric_is_a_counter() {
    let (_fake, _server, _client) = start_fake();
    // Panics if the metric has another type. The other metrics of the page can't be written
    // here, as some belong to the storages of the other tests.
    esm_runtime::metrics::get_or_create_counter(r#"vm_vmselect_conns{addr="localhost:0"}"#);
}
