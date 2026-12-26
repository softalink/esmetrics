//! Extracted from `TestMatchTagFilters` in `lib/storage/index_db_test.go`.

/// Key, value, is_negative, is_regexp.
type Filter = (&'static str, &'static str, bool, bool);

/// Filters and whether they match the metric name.
#[rustfmt::skip]
pub(super) const MATCH_TAG_FILTERS: &[(&[Filter], bool)] = &[
    (&[("", "foobar_metric", false, false)], true),
    (&[], true),
    (&[("", "foobar", false, false)], false),
    (&[("", "obar.+", false, true)], false),
    (&[("", "foobar_metric", true, false)], false),
    (&[("", "foob.+metric", true, true)], false),
    (&[("", ".+", true, true)], false),
    (&[("", "foobar_metric", false, false)], true),
    (&[("", "foobar.+etric", false, true)], true),
    (&[("", "obar_metric", true, false)], true),
    (&[("", "ob.+metric", true, true)], true),
    (&[("", ".+", false, true)], true),
    (&[("non-existing-tag", "foobar|", false, true)], true),
    (&[("non-existing-tag", "foobar", false, false)], false),
    (&[("non-existing-tag", "obar.+", false, true)], false),
    (&[("non-existing-tag", "foobar_metric", true, false)], true),
    (&[("non-existing-tag", "foob.+metric", true, true)], true),
    (&[("non-existing-tag", ".+", true, true)], true),
    (&[("non-existing-tag", ".+", false, true)], false),
    (&[("key 0", "foobar", false, false)], false),
    (&[("key 1", "obar.+", false, true)], false),
    (&[("key 2", "value 2", true, false)], false),
    (&[("key 3", "v.+lue 3", true, true)], false),
    (&[("key 3", ".+", true, true)], false),
    (&[("key 3", "|value 3", true, true)], false),
    (&[("key 3", "|value 2", true, true)], true),
    (&[("key 0", "value 0", false, false)], true),
    (&[("key 1", ".+lue 1", false, true)], true),
    (&[("key 2", "value 3", true, false)], true),
    (&[("key 3", "v.+lue 2|", true, true)], true),
    (&[("key 3", "", true, false)], true),
    (&[("key 3", ".+", false, true)], true),
    (&[("key 0", "value 0", false, false), ("key 2", "value [0-9]", false, true), ("key 3", "value 23", true, false), ("key 2", "lue.+43", true, true), ("", "foobar_metric", false, false), ("", "foo.+metric", false, true), ("", "sdfdsf", true, false), ("", "o.+metr", true, true)], true),
    (&[("key 0", "value 0", false, false), ("key 2", "value [0-9]", false, true), ("key 3", "value 23", true, false), ("key 2", "v.+2", true, true), ("", "obar_metric", false, false), ("", "oo.+metric", false, true), ("", "sdfdsf", true, false), ("", "o.+metr", true, true)], false),
    (&[("", "foobar_metric", false, false), ("non-existing-metric", "foobar", false, false)], false),
];
