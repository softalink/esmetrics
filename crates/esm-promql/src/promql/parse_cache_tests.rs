use super::*;

fn test_get_parse_cache_value(q: &str) -> Arc<ParseCacheValue> {
    Arc::new(ParseCacheValue { e: metricsql::parse(q).map(Arc::new).map_err(|err| err.to_string()) })
}

fn test_generate_queries(items: usize) -> Vec<String> {
    (0..items).map(|i| format!(r#"node_time_seconds{{instance="node{i}", job="job{i}"}}"#)).collect()
}

#[test]
fn parse_cache() {
    let pc = ParseCache::default();
    assert!(pc.is_empty() && pc.misses() == 0 && pc.requests() == 0);

    let q1 = r#"foo{bar="baz"}"#;
    let v1 = test_get_parse_cache_value(q1);
    let q2 = r#"foo1{bar1="baz1"}"#;
    let v2 = test_get_parse_cache_value(q2);

    let same = |res: Option<Arc<ParseCacheValue>>, v: &Arc<ParseCacheValue>| res.is_some_and(|r| Arc::ptr_eq(&r, v));

    pc.put(q1, v1.clone());
    assert_eq!(pc.len(), 1);

    assert!(pc.get(q2).is_none(), "unexpected non-empty value obtained from cache");
    assert_eq!(pc.len(), 1);
    assert_eq!(pc.misses(), 1);
    assert_eq!(pc.requests(), 1);

    pc.put(q2, v2.clone());
    assert_eq!(pc.len(), 2);

    assert!(same(pc.get(q1), &v1));
    assert!(same(pc.get(q2), &v2));

    pc.put(q2, v2.clone());
    assert_eq!(pc.len(), 2);
    assert_eq!(pc.misses(), 1);
    assert_eq!(pc.requests(), 3);

    assert!(same(pc.get(q2), &v2));
    assert_eq!(pc.len(), 2);
    assert_eq!(pc.misses(), 1);
    assert_eq!(pc.requests(), 4);
}

#[test]
fn parse_cache_bucket_overflow() {
    let b = ParseBucket::new();

    // +2 for overflow and clean up
    let queries = test_generate_queries(PARSE_BUCKET_MAX_LEN + 2);

    // Same value for all keys
    let v = test_get_parse_cache_value(&queries[0]);

    // Fill bucket
    for q in &queries[..PARSE_BUCKET_MAX_LEN] {
        b.put(q, v.clone());
    }
    assert_eq!(b.len(), PARSE_BUCKET_MAX_LEN as u64);

    // Overflow bucket
    b.put(&queries[PARSE_BUCKET_MAX_LEN], v.clone());
    assert_eq!(b.len(), PARSE_BUCKET_MAX_LEN as u64 + 1);

    // Clean up;
    let old_len = b.len();
    let overflow = (old_len as f64 * PARSE_BUCKET_FREE_PERCENT) as u64;
    let expected_len = old_len - overflow + 1; // +1 for new entry

    b.put(&queries[PARSE_BUCKET_MAX_LEN + 1], v);
    assert_eq!(b.len(), expected_len);
}
