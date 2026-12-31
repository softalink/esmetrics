//! Metric ids without other index entries must be deleted, so the series are registered again.
use esm_storage::storage::index_db::generate_tsid;
use esm_storage::storage::index_key::{
    KV_SEPARATOR_CHAR, NS_PREFIX_DATE_METRIC_NAME_TO_TSID, NS_PREFIX_DATE_TAG_TO_METRIC_IDS,
    NS_PREFIX_DATE_TO_METRIC_ID, NS_PREFIX_METRIC_ID_TO_METRIC_NAME, NS_PREFIX_METRIC_ID_TO_TSID,
    NS_PREFIX_TAG_TO_METRIC_IDS, marshal_common_prefix,
};
use esm_storage::storage::partition::PartitionIndex;
use esm_storage::storage::time::MSEC_PER_DAY;

use super::*;

/// The missing entry.
#[derive(Clone, Copy, PartialEq)]
enum Skip {
    MetricIdToTsid,
    MetricIdToMetricName,
}

#[test]
fn storage_search_tsids_corrupted_index() {
    [false, true].into_iter().for_each(|disable_per_day_index| check(Skip::MetricIdToTsid, disable_per_day_index));
}

#[test]
fn storage_search_metric_names_corrupted_index() {
    [false, true]
        .into_iter()
        .for_each(|disable_per_day_index| check(Skip::MetricIdToMetricName, disable_per_day_index));
}

/// `testCreateIndexItems` from Go tests for a metric without labels.
fn index_items(date: u64, group: &str, skip: Skip) -> (u64, Vec<Vec<u8>>) {
    let mn = metric_name(group, &[]);
    let tsid = generate_tsid(&mn);
    let (metric_id, date) = (tsid.metric_id.to_be_bytes(), date.to_be_bytes());
    let (mut name, mut tsid_bytes) = (Vec::new(), Vec::new());
    mn.marshal(&mut name);
    tsid.marshal(&mut tsid_bytes);
    // The metric group is stored as the tag with the empty key.
    let mut group = Vec::new();
    mn.marshal_without_tenant(&mut group);
    let tag = [&[1], &group[..], &metric_id].concat();
    let prefix = |ns_prefix| {
        let mut dst = Vec::new();
        marshal_common_prefix(&mut dst, ns_prefix, mn.tenant);
        dst
    };

    let mut items = Vec::new();
    if skip != Skip::MetricIdToMetricName {
        items.push([&prefix(NS_PREFIX_METRIC_ID_TO_METRIC_NAME)[..], &metric_id[..], &name].concat());
    }
    if skip != Skip::MetricIdToTsid {
        items.push([&prefix(NS_PREFIX_METRIC_ID_TO_TSID)[..], &metric_id[..], &tsid_bytes].concat());
    }
    items.push([&prefix(NS_PREFIX_TAG_TO_METRIC_IDS)[..], &tag[..]].concat());
    items.push([&prefix(NS_PREFIX_DATE_TO_METRIC_ID)[..], &date[..], &metric_id].concat());
    items.push([&[NS_PREFIX_DATE_METRIC_NAME_TO_TSID], &date[..], &name, &[KV_SEPARATOR_CHAR], &tsid_bytes].concat());
    items.push([&prefix(NS_PREFIX_DATE_TAG_TO_METRIC_IDS)[..], &date[..], &tag].concat());
    (tsid.metric_id, items)
}

fn check(skip: Skip, disable_per_day_index: bool) {
    const NUM_METRICS: usize = 10;
    let clock = Clock::new();
    let dir = tempfile::tempdir().unwrap();
    let s = open(&dir, OpenOptions { disable_per_day_index, ..OpenOptions::default() });
    let day = clock::now_millis() / MSEC_PER_DAY;
    let tr = time_range(day * MSEC_PER_DAY, (day + 1) * MSEC_PER_DAY - 1);
    let ptw = s.table().must_get_partition(tr.min_timestamp);
    let idb = ptw.idb();

    // Simulate corrupted index by not creating some entries.
    let (want_metric_ids, items): (Vec<_>, Vec<_>) =
        (0..NUM_METRICS).map(|i| index_items(day as u64, &format!("metric_{i}"), skip)).unzip();
    idb.table().add_items(items.iter().flatten().map(Vec::as_slice));
    idb.debug_flush();

    let tfss = [tag_filters(&[("__name__", ".*", false, true)])];
    let search_metric_ids = || {
        let mut metric_ids = Vec::new();
        let found = idb.search_metric_ids(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT).unwrap();
        found.append_to(&mut metric_ids);
        metric_ids
    };
    // Returns the number of found results.
    let search = || match skip {
        Skip::MetricIdToTsid => s.search_tsids(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT).unwrap().len(),
        Skip::MetricIdToMetricName => {
            s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT).unwrap().len()
        }
    };
    let missing_count = || {
        let m = metrics(&s).table_metrics.total.index_db_metrics;
        match skip {
            Skip::MetricIdToTsid => m.missing_tsids_for_metric_id,
            Skip::MetricIdToMetricName => m.missing_metric_names_for_metric_id,
        }
    };

    // Ensure that metric ids can be searched.
    assert_eq!(search_metric_ids(), want_metric_ids);
    // The corrupted index lets to find ids by tag (`__name__` tag in our case) but it lacks other entries and hence
    // the empty search result. The code detects this and puts such ids into a special cache.
    assert_eq!(search(), 0);
    // Ensure that the ids still can be searched.
    assert_eq!(search_metric_ids(), want_metric_ids);
    // Ensure the metric that counts such ids is not incremented yet.
    assert_eq!(missing_count(), 0);

    clock.sleep(&s, Duration::from_secs(61));

    // If the same search is repeated after 1 minute, the ids are marked as deleted.
    assert_eq!(search(), 0);
    // As a result they cannot be searched anymore.
    assert_eq!(search_metric_ids(), [0_u64; 0]);
    // Ensure the metric is incremented after the deletion.
    assert_eq!(missing_count(), NUM_METRICS as u64);
    drop(ptw);
    s.must_close();
}
