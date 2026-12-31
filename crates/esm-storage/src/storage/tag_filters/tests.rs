use super::*;
use crate::testutil::tenant;

mod find;
mod match_suffix;
mod tables;

/// Key, value, isNegative, isRegexp.
type Filter = (&'static [u8], &'static [u8], bool, bool);
type CompositeCase = (&'static [Filter], &'static [&'static [Filter]]);
type RegexpCase =
    (&'static str, &'static [&'static str], &'static [&'static str], &'static [&'static str], &'static str);

#[test]
fn convert_to_composite_tag_filters() {
    for &(filters, expected) in tables::COMPOSITE {
        let mut tfs = TagFilters::new(tenant());
        for (key, value, is_negative, is_regexp) in filters {
            tfs.add(key, value, *is_negative, *is_regexp).unwrap();
        }
        let converted = convert_to_composite_tag_filterss(&[Arc::new(tfs)]);
        let result: Vec<Vec<_>> = converted
            .iter()
            .map(|tfs| tfs.tfs.iter().map(|tf| (&tf.key[..], &tf.value[..], tf.is_negative, tf.is_regexp)).collect())
            .collect();
        assert!(converted.iter().all(|tfs| tfs.tenant == tenant()));
        assert_eq!(result, expected, "filters={filters:?}");
    }
}

#[test]
fn get_common_prefix() {
    let f = |a: &[&str], expected_prefix: &str| {
        let ss: Vec<_> = a.iter().map(|s| s.as_bytes().to_vec()).collect();
        let (prefix, result) = super::get_common_prefix(&ss);
        assert_eq!(prefix, expected_prefix.as_bytes());
        assert_eq!(result.len(), ss.len());
        for (s, suffix) in ss.iter().zip(&result) {
            assert_eq!(s.strip_prefix(&prefix[..]), Some(&suffix[..]));
        }
    };
    f(&[], "");
    f(&["foo"], "foo");
    f(&["foo", "bar"], "");
    f(&["foo1", "foo2", "foo34"], "foo");
}

#[test]
fn get_regexp_from_cache() {
    for &(s, or_values, matches, mismatches, suffix) in tables::REGEXPS {
        for _ in 0..3 {
            let rcv = super::get_regexp_from_cache(s).unwrap();
            assert_eq!(rcv.or_values, or_values, "unexpected orValues for s={s:?}");
            assert_eq!(rcv.literal_suffix, suffix.as_bytes(), "unexpected literal suffix for s={s:?}");
            for m in matches {
                assert!(rcv.re_match.is_match(m.as_bytes()), "s={s:?} must match {m:?}");
            }
            for m in mismatches {
                assert!(!rcv.re_match.is_match(m.as_bytes()), "s={s:?} must mismatch {m:?}");
            }
        }
    }
}

struct SuffixTester {
    tf: TagFilter,
}

impl SuffixTester {
    #[track_caller]
    fn new(value: &str, is_negative: bool, is_regexp: bool, expected_prefix: &str) -> Self {
        let tf = TagFilter::new(b"prefix", b"key", value.as_bytes(), is_negative, is_regexp).unwrap();
        let mut prefix = b"prefix".to_vec();
        marshal_tag_value(&mut prefix, b"key");
        marshal_tag_value_no_trailing_tag_separator(&mut prefix, expected_prefix.as_bytes());
        assert_eq!(tf.prefix, prefix);
        Self { tf }
    }

    #[track_caller]
    fn check(&self, suffix: &str, want: bool) {
        let mut escaped = Vec::new();
        marshal_tag_value(&mut escaped, suffix.as_bytes());
        let is_match = self.tf.match_suffix(&escaped).unwrap();
        assert_eq!(is_match != self.tf.is_negative, want, "filter={}, suffix={suffix:?}", self.tf);

        let entry = [&self.tf.prefix[..], &escaped].concat();
        assert_eq!(self.tf.is_match(&entry).unwrap(), want, "filter={}, suffix={suffix:?}", self.tf);
    }

    #[track_caller]
    fn must_match(&self, suffix: &str) {
        self.check(suffix, true);
    }

    #[track_caller]
    fn must_mismatch(&self, suffix: &str) {
        self.check(suffix, false);
    }
}

#[test]
fn simplify_regexp() {
    for &(s, prefix, suffix) in tables::SIMPLIFY {
        // The second result comes from cache.
        for _ in 0..2 {
            assert_eq!(super::simplify_regexp(s), (prefix.to_owned(), suffix.to_owned()), "s={s:?}");
        }
    }
}

#[test]
fn tag_filters_string() {
    let mut tfs = TagFilters::new(tenant());
    let mut must_add = |key: &str, value: &str, is_negative, is_regexp| {
        tfs.add(key.as_bytes(), value.as_bytes(), is_negative, is_regexp).unwrap();
    };
    must_add("", "metric_name", false, false);
    must_add("tag_re", "re.value", false, true);
    must_add("tag_nre", "nre.value", true, true);
    must_add("tag_n", "n_value", true, false);
    must_add("tag_re_graphite", "foo\\.bar", false, true);
    let expected =
        r#"__name__="metric_name",tag_re=~"re.value",tag_nre!~"nre.value",tag_n!="n_value",tag_re_graphite="foo.bar""#;
    assert_eq!(tfs.to_string(), format!("{{{}{expected}}}", tenant().filters_prefix()));
}

#[test]
fn tag_filters_add_empty() {
    #[track_caller]
    fn expect(tfs: &TagFilters, idx: usize, value: &str, is_negative: bool, is_regexp: bool) {
        let tf = &tfs.tfs[idx];
        assert_eq!((&tf.value[..], tf.is_negative, tf.is_regexp), (value.as_bytes(), is_negative, is_regexp));
    }
    let must_add = |tfs: &mut TagFilters, key: &str, value: &str, is_negative, is_regexp| {
        tfs.add(key.as_bytes(), value.as_bytes(), is_negative, is_regexp).unwrap();
    };
    let tfs = &mut TagFilters::new(tenant());

    // Empty filters
    must_add(tfs, "", "", false, false);
    expect(tfs, 0, ".+", true, true);
    must_add(tfs, "foo", "", false, false);
    expect(tfs, 1, ".+", true, true);
    must_add(tfs, "foo", "", true, false);
    expect(tfs, 2, ".+", false, true);

    // Empty regexp filters
    tfs.reset(tenant());
    must_add(tfs, "foo", ".*", false, true);
    assert!(tfs.tfs.is_empty(), "unexpectedly added empty regexp filter {tfs}");
    must_add(tfs, "foo", ".*", true, true);
    expect(tfs, 0, ".+", true, true);
    must_add(tfs, "foo", "foo||bar", false, true);
    expect(tfs, 1, "foo||bar", false, true);

    // Verify that other filters are added normally.
    tfs.reset(tenant());
    must_add(tfs, "", "foobar", false, false);
    assert_eq!(tfs.tfs.len(), 1);
    must_add(tfs, "bar", "foobar", true, false);
    assert_eq!(tfs.tfs.len(), 2);
    must_add(tfs, "", "foo.+bar", true, true);
    assert_eq!(tfs.tfs.len(), 3);
    must_add(tfs, "bar", "foo.+bar", false, true);
    assert_eq!(tfs.tfs.len(), 4);
    must_add(tfs, "bar", "foo.*", false, true);
    assert_eq!(tfs.tfs.len(), 5);
}

#[test]
fn tag_filter_less() {
    #[track_caller]
    fn check(first: &TagFilter, second: &TagFilter) {
        assert!(first.less(second), "{first:?} must be less than {second:?}");
        assert!(!second.less(first), "{second:?} mustn't be less than {first:?}");
    }
    let new = |key: &[u8], match_cost| TagFilter { key: key.to_vec(), match_cost, ..TagFilter::default() };

    // Composite filters come first, although the cost of the normal filter is smaller
    check(&new(&[&[COMPOSITE_TAG_KEY_PREFIX][..], b"composite"].concat(), 20), &new(b"normal", 10));

    // Lower matchCost comes first (when neither is composite)
    check(&new(b"key1", 5), &new(b"key1", 15));

    // Non-regexp filters come first
    check(&new(b"key2", 10), &TagFilter { is_regexp: true, ..new(b"key2", 10) });

    // Fewer orSuffixes come first
    check(
        &TagFilter { or_suffixes: vec![b"a".to_vec()], ..new(b"key3", 10) },
        &TagFilter { or_suffixes: vec![b"a".to_vec(), b"b".to_vec()], ..new(b"key3", 10) },
    );

    // Non-negative filters come first
    check(&new(b"key4", 10), &TagFilter { is_negative: true, ..new(b"key4", 10) });

    // Lower lexicographical prefix comes first
    check(
        &TagFilter { prefix: b"aaa".to_vec(), ..new(b"key5", 10) },
        &TagFilter { prefix: b"bbb".to_vec(), ..new(b"key5", 10) },
    );
}

#[test]
fn tag_filters_add() {
    let mut tfs = TagFilters::new(tenant());
    let mut f = |key: &str, value: &str, is_negative, is_regexp, want: usize| {
        tfs.add(key.as_bytes(), value.as_bytes(), is_negative, is_regexp).unwrap();
        assert_eq!(tfs.tfs.len(), want);
    };

    // .* filter matches anything and therefore is not added to tfs.
    f("key0", ".*", false, true, 0);

    // empty filter matches only empty label values and is added to tfs.
    f("key1", "", false, false, 1);

    f("key2", "value", false, false, 2);
    f("key3", "value.*", false, true, 3);
    f("key4", "value", true, false, 4);
    f("key5", "value.*", true, true, 5);

    // .* filter matches anything and therefore is not added to tfs.
    f("", ".*", false, true, 5);

    // empty filter matches only empty label values and is added to tfs.
    f("", "", false, false, 6);

    f("", "value", false, false, 7);
    f("", "value.*", false, true, 8);
    f("", "value", true, false, 9);
    f("", "value.*", true, true, 10);
}

#[test]
fn graphite_query() {
    let paths = ["foo.bar", "foo.abc"].map(|s| s.as_bytes().to_vec());
    let mut tfs = TagFilters::new(tenant());
    tfs.add_graphite_query(b"foo.*", &paths, false);
    tfs.add_graphite_query(b"none.*", &[], false);
    let entry = |name: &[u8]| {
        let mut b = tfs.common_prefix.clone();
        marshal_tag_value(&mut b, b"");
        marshal_tag_value(&mut b, name);
        b
    };
    let tf = &tfs.tfs[0];
    assert_eq!((&tf.regexp_prefix[..], &tf.or_suffixes[..]), (&b"foo."[..], &[b"abc".to_vec(), b"bar".to_vec()][..]));
    for (name, want) in [("foo.bar", true), ("foo.abc", true), ("foo.", false), ("foo.barx", false)] {
        assert_eq!(tf.is_match(&entry(name.as_bytes())).unwrap(), want, "{name}");
    }
    assert!(!tfs.tfs[1].is_match(&entry(b"none.x")).unwrap());

    // Regexps on metric names with a dotted suffix get an additional filter on the reversed name.
    let mut tfs = TagFilters::new(tenant());
    tfs.add(b"", br"foo\.[^.]*\.baz", false, true).unwrap();
    let want = r#"__name__=~"foo\\.[^.]*\\.baz",__graphite_reverse__=~"zab\\..*""#;
    assert_eq!(tfs.to_string(), format!("{{{}{want}}}", tenant().filters_prefix()));
}
