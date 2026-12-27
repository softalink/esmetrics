use super::*;
use crate::storage::metric_name::MetricName;
use crate::storage::tag_filters::{TagFilters, convert_to_composite_tag_filterss};
use crate::testutil::tenant;

mod tables;

/// Matches the same metric name as in Go.
fn matches(tfs: &[TagFilter]) -> bool {
    let mut mn = MetricName { tenant: tenant(), metric_group: b"foobar_metric".to_vec(), ..MetricName::default() };
    (0..5).for_each(|i| mn.add_tag(format!("key {i}"), format!("value {i}")));
    let mut metric_name = Vec::new();
    mn.marshal(&mut metric_name);
    super::match_tag_filters(&metric_name, &mut tfs.iter().map(Cow::Borrowed).collect::<Vec<_>>()).unwrap()
}

fn new_tag_filters(filters: &[(&str, &str, bool, bool)]) -> TagFilters {
    let mut tfs = TagFilters::new(tenant());
    for &(key, value, is_negative, is_regexp) in filters {
        tfs.add(key.as_bytes(), value.as_bytes(), is_negative, is_regexp).unwrap();
    }
    tfs
}

#[test]
fn match_tag_filters() {
    for &(filters, want) in tables::MATCH_TAG_FILTERS {
        assert_eq!(matches(&new_tag_filters(filters).tfs), want, "{filters:?}");
    }
}

#[test]
fn failed_filter_is_moved_to_start() {
    let tfs = new_tag_filters(&[("key 0", "value 0", false, false), ("key 1", "x", false, false)]).tfs;
    let mut tfs: Vec<_> = tfs.iter().map(Cow::Borrowed).collect();
    let mut metric_name = Vec::new();
    let mut mn = MetricName { tenant: tenant(), ..MetricName::default() };
    mn.add_tag("key 0", "value 0");
    mn.marshal(&mut metric_name);
    assert!(!super::match_tag_filters(&metric_name, &mut tfs).unwrap());
    assert_eq!(tfs[0].key, b"key 1");
}

#[test]
fn composite_filters_are_removed() {
    // Special chars are escaped in the index.
    for name in ["foobar_metric", "a\x00b\x01c\x02"] {
        for value in ["value 1", "value 1\x01"] {
            let tfs = new_tag_filters(&[("", name, false, false), ("key 1", value, false, false)]);
            let composite = convert_to_composite_tag_filterss(&[std::sync::Arc::new(tfs)]);
            let refs: Vec<_> = composite[0].tfs.iter().collect();
            assert!(refs.iter().any(|tf| tf.is_composite()));
            let mut tfs = remove_composite_tag_filters(&refs, &composite[0].common_prefix);
            assert!(tfs.iter().all(|tf| !tf.is_composite()));
            let mut mn = MetricName { tenant: tenant(), metric_group: name.into(), ..MetricName::default() };
            mn.add_tag("key 1", value);
            for (tag_value, want) in [(value, true), ("other", false)] {
                mn.set_tag(b"key 1", tag_value.as_bytes());
                let mut metric_name = Vec::new();
                mn.marshal(&mut metric_name);
                assert_eq!(super::match_tag_filters(&metric_name, &mut tfs).unwrap(), want, "{name:?} {tag_value:?}");
            }
        }
    }
}
