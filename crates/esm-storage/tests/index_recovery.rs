//! Metric ids without other index entries must be deleted, so the series are registered again.
//! The fake clock is process-wide, so this is a separate binary.
use std::sync::Arc;
use std::time::Duration;

use esm_cache::workingsetcache::Cache;
use esm_runtime::clock::FakeClock;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::TenantToken;
use esm_storage::storage::index_db::{IndexDb, IndexDbEnv, IndexDbMetrics};
use esm_storage::storage::index_key::{NS_PREFIX_DATE_TAG_TO_METRIC_IDS, marshal_common_prefix};
use esm_storage::storage::partition::PartitionIndex;
use esm_storage::storage::tag_filters::TagFilters;
use esm_storage::storage::time::{MSEC_PER_DAY, TimeRange};
use esm_storage::tenant::Tenant;

/// The single-node server ignores it.
fn tenant() -> Tenant {
    TenantToken { account_id: 12, project_id: 34 }.into()
}

/// 2000-01-01T00:00:00Z
const TIMESTAMP: i64 = 946_684_800_000;

#[test]
fn metric_ids_missing_for_a_minute_are_deleted() {
    let clock = FakeClock::install(TIMESTAMP * 1_000_000);
    let dir = tempfile::tempdir().unwrap();
    let env = IndexDbEnv::new(false, 0, Arc::default(), Cache::new(1234), Cache::new(1234));
    let month = TimeRange::from_partition_timestamp(TIMESTAMP);
    let db = IndexDb::must_open(1, month, "test", dir.path(), Arc::new(env), false);
    // There is only the entry by metric name.
    let date = (TIMESTAMP / MSEC_PER_DAY) as u64;
    let mut row = Vec::new();
    marshal_common_prefix(&mut row, NS_PREFIX_DATE_TAG_TO_METRIC_IDS, tenant());
    row.extend([&date.to_be_bytes()[..], b"\x01metric\x01", &42_u64.to_be_bytes()].concat());
    db.table().add_items([&row[..]]);
    db.debug_flush();

    let mut tfs = TagFilters::new(tenant());
    tfs.add(b"", b"metric", false, false).unwrap();
    let tfss = [Arc::new(tfs)];
    let tr = TimeRange { min_timestamp: TIMESTAMP, max_timestamp: TIMESTAMP };
    let qt = Tracer::new(false, format_args!(""));
    // Returns the number of deleted ids after searching for the series.
    let search = || {
        assert_eq!(db.search_tsids(&|| Ok(()), &qt, &tfss, tr, 10).unwrap(), []);
        assert!(db.search_metric_names(&|| Ok(()), &qt, &tfss, tr, 10).unwrap().is_empty());
        db.deleted_metric_ids().len()
    };
    assert_eq!(search(), 0);
    clock.advance(Duration::from_secs(60));
    assert_eq!(search(), 0);
    clock.advance(Duration::from_secs(1));
    assert_eq!(search(), 1);
    assert!(db.deleted_metric_ids().has(42));
    let mut m = IndexDbMetrics::default();
    db.update_metrics(&mut m);
    // The deleted id isn't found by the search for metric names.
    assert_eq!((m.missing_tsids_for_metric_id, m.missing_metric_names_for_metric_id), (1, 0));
    db.must_close();
}
