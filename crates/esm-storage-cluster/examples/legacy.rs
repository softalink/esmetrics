//! The Rust side of `tools/tenant_format/legacy_test.go`: `legacy <data dir> <1 or 2>`.
use std::sync::Arc;

use esm_runtime::querytracer::Tracer;
use esm_storage_cluster::storage::metric_name::marshal_metric_name_raw;
use esm_storage_cluster::storage::tag_filters::TagFilters;
use esm_storage_cluster::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage_cluster::storage::{MetricRow, OpenOptions, Search, Storage};
use esm_storage_cluster::tenant::Tenant;

/// 2025-06-10
const DAY: i64 = 1_749_513_600_000;
const TR: TimeRange = TimeRange { min_timestamp: DAY, max_timestamp: DAY + MSEC_PER_DAY - 1 };

fn filters(tenant: Tenant, value: &str) -> [Arc<TagFilters>; 1] {
    let mut tfs = TagFilters::new(tenant);
    tfs.add(b"", value.as_bytes(), false, true).unwrap();
    [Arc::new(tfs)]
}

fn check(s: &Storage, tenant: Tenant, want: &[&str]) {
    let qt = Tracer::new(false, format_args!(""));
    let mut got = s.search_label_values(&|| Ok(()), &qt, tenant, b"__name__", &[], TR, 1000, 1000).unwrap();
    got.sort_unstable();
    assert_eq!(got, want.iter().map(|name| name.as_bytes().to_vec()).collect::<Vec<_>>(), "{tenant}");
    let mut search = Search::new(&|| Ok(()), &qt, s, &filters(tenant, ".*"), TR, 1000).unwrap();
    let mut blocks = 0;
    while search.next_metric_block(&|| Ok(())).unwrap() {
        blocks += 1;
    }
    assert_eq!(blocks, want.len(), "{tenant}");
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let s = Storage::must_open(&args[1], OpenOptions::default());
    let legacy = s.legacy_index_dbs();
    assert!(legacy.prev().is_some() && legacy.curr().is_some());
    drop(legacy);
    let (a, b) = (Tenant { account_id: 0, project_id: 0 }, Tenant { account_id: 3, project_id: 4 });
    if args[2] == "1" {
        check(&s, a, &["m_0", "m_1", "m_2"]);
        check(&s, b, &["m_0", "m_1", "m_2", "m_3", "m_4", "m_5"]);
        let qt = Tracer::new(false, format_args!(""));
        assert_eq!(s.delete_series(&|| Ok(()), &qt, &filters(b, "m_1"), 1000).unwrap(), 1);
        let mut metric_name_raw = Vec::new();
        marshal_metric_name_raw(&mut metric_name_raw, a, [(&b"__name__"[..], &b"new"[..])]);
        s.add_rows(&[MetricRow { metric_name_raw, timestamp: DAY, value: 1.0 }], 64);
        s.debug_flush();
        check(&s, a, &["m_0", "m_1", "m_2", "new"]);
    } else {
        check(&s, a, &["m_0", "m_1", "new"]);
    }
    check(&s, b, &["m_0", "m_2", "m_3", "m_4", "m_5"]);
    s.must_close();
    println!("OK: Rust reads the legacy indexes, step {}", args[2]);
}
