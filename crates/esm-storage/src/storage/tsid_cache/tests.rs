use super::*;

const MB: usize = 1024 * 1024;

fn tsid(metric_id: u64) -> Tsid {
    Tsid { tenant: Default::default(), metric_group_id: 1, job_id: 2, instance_id: 3, metric_id }
}

fn set(c: &TsidCache, labels: &str, group: &str, metric_id: u64) {
    c.set(hash(labels.as_bytes()), labels.as_bytes(), group.as_bytes(), tsid(metric_id));
}

fn get(c: &TsidCache, labels: &str, group: &str) -> Option<u64> {
    c.get(hash(labels.as_bytes()), labels.as_bytes(), group.as_bytes(), |series| series.tsid.metric_id)
}

fn stats(c: &TsidCache) -> fastcache::Stats {
    let mut s = fastcache::Stats::default();
    c.update_stats(&mut s);
    s
}

#[test]
fn set_get() {
    let c = TsidCache::new(100 * MB);
    // The number of groups is enough for creating the index.
    for host in 0..100 {
        for group in 0..host % 50 + 1 {
            set(&c, &format!("host{host}"), &format!("group{group}"), host * 100 + group);
        }
    }
    for host in 0..100 {
        for group in 0..60 {
            let want = (group < host % 50 + 1).then_some(host * 100 + group);
            assert_eq!(get(&c, &format!("host{host}"), &format!("group{group}")), want, "{host} {group}");
        }
    }
    assert_eq!(get(&c, "host", "group0"), None);
    // Labels and groups with the same concatenation are distinct.
    assert_eq!(get(&c, "host1g", "roup0"), None);

    let s = stats(&c);
    assert_eq!((s.entries_count, s.get_calls, s.collisions), (2550, 6002, 0));
    assert_eq!(s.misses, 6002 - 2550);
    assert!(s.bytes_size > 2550 * 40 && s.bytes_size < 2550 * 100, "{}", s.bytes_size);

    // Replace the id.
    set(&c, "host7", "group3", 42);
    assert_eq!(get(&c, "host7", "group3"), Some(42));
    assert_eq!(get(&c, "host7", "group4"), Some(704));
    assert_eq!(stats(&c).entries_count, 2550);

    c.reset();
    assert_eq!(get(&c, "host7", "group3"), None);
    let s = stats(&c);
    assert_eq!((s.entries_count, s.bytes_size), (0, 0));
}

#[test]
fn find_with_guess() {
    let c = TsidCache::new(MB);
    ["a", "bb", "", "ccc"].iter().zip(0..).for_each(|(group, id)| set(&c, "labels", group, id));
    let h = hash(b"labels");
    let shard = c.read(h);
    let entry = shard.get(h, b"labels").unwrap();
    for guess in 0..6 {
        for (i, group) in ["a", "bb", "", "ccc"].iter().enumerate() {
            let (position, series) = entry.find(group.as_bytes(), guess).unwrap();
            assert_eq!((position, series.tsid.metric_id), (i, i as u64));
        }
        assert!(entry.find(b"cc", guess).is_none());
    }
}

/// A match of the hash is not enough: another set of labels must be treated as missing.
#[test]
fn hash_collision() {
    let c = TsidCache::new(MB);
    let h = 123;
    let get = |labels: &[u8]| c.get(h, labels, b"g", |series| series.tsid.metric_id);
    c.set(h, b"a", b"g", tsid(1));
    c.set(h, b"a", b"g2", tsid(2));
    assert_eq!((get(b"a"), get(b"b")), (Some(1), None));
    assert_eq!(stats(&c).collisions, 1);
    c.set(h, b"b", b"g", tsid(3));
    assert_eq!((get(b"a"), get(b"b")), (None, Some(3)));
    assert_eq!(stats(&c).entries_count, 1);
}

#[test]
fn unused_series_are_evicted() {
    let c = TsidCache::new(MB);
    for (group, id) in [("used", 1), ("unused", 2)] {
        set(&c, "both", group, id);
    }
    set(&c, "unused", "unused", 3);
    // Entries survive a single rotation, and requests prolong their life.
    for _ in 0..5 {
        c.rotate();
        assert_eq!(get(&c, "both", "used"), Some(1));
    }
    assert_eq!(stats(&c).entries_count, 1);
    assert_eq!(get(&c, "both", "unused"), None);
    assert_eq!(get(&c, "unused", "unused"), None);
    c.rotate();
    c.rotate();
    assert_eq!(stats(&c).bytes_size, 0);
}

#[test]
fn old_series_are_evicted_when_they_are_not_needed() {
    let c = TsidCache::new(MB);
    set(&c, "host1", "used", 1);
    set(&c, "host2", "unused", 2);
    c.rotate();
    // There are too few requests.
    (0..900).for_each(|_| assert_eq!(get(&c, "host1", "used"), Some(1)));
    c.drop_old_series_if_unused(0.001);
    assert_eq!(stats(&c).entries_count, 2);
    (0..1000).for_each(|_| assert_eq!(get(&c, "host1", "used"), Some(1)));
    c.drop_old_series_if_unused(0.001);
    assert_eq!(stats(&c).entries_count, 1);
}

#[test]
fn size_is_limited() {
    let c = TsidCache::new(8 * MB);
    for i in 0..200_000 {
        set(&c, &format!("some_label_with_unique_value_{i}"), "group", i);
        // The just added series mustn't be evicted.
        assert_eq!(get(&c, &format!("some_label_with_unique_value_{i}"), "group"), Some(i));
    }
    let s = stats(&c);
    assert!(s.bytes_size <= 9 * MB as u64 && s.bytes_size > 4 * MB as u64, "{}", s.bytes_size);
    let found = (0..200_000).filter(|i| get(&c, &format!("some_label_with_unique_value_{i}"), "group").is_some());
    assert_eq!(found.count() as u64, s.entries_count);
}

/// A set of labels may take much more than an even share of the cache.
#[test]
fn many_series_with_the_same_labels() {
    const GROUPS: u64 = 20_000;
    let c = TsidCache::new(222_000_000);
    let group = |i: u64| format!("some_metric_name_total_{i}").into_bytes();
    // Hashes of all the labels belong to the same shard.
    let neighbours = [(1, b"host1"), (2, b"host2"), (3, b"host3")];
    neighbours.iter().for_each(|&(h, labels)| c.set(h, labels, b"g", tsid(h)));
    for i in 0..GROUPS {
        c.set(0, b"labels", &group(i), tsid(i));
    }
    let misses = (0..GROUPS).filter(|&i| c.get(0, b"labels", &group(i), |s| s.tsid.metric_id) != Some(i)).count();
    assert_eq!(misses, 0);
    for (h, labels) in neighbours {
        assert_eq!(c.get(h, labels, b"g", |s| s.tsid.metric_id), Some(h));
    }
    assert_eq!(stats(&c).entries_count, GROUPS + 3);
}

/// Only a part of series is evicted if a single set of labels doesn't fit the cache.
#[test]
fn size_is_limited_for_series_with_the_same_labels() {
    const GROUPS: u64 = 100_000;
    let c = TsidCache::new(MB);
    let mut max_size = 0;
    for i in 0..GROUPS {
        set(&c, "labels", &format!("group{i}"), i);
        // The just added series mustn't be evicted.
        assert_eq!(get(&c, "labels", &format!("group{i}")), Some(i));
        if i % 100 == 0 {
            let s = stats(&c);
            max_size = max_size.max(s.bytes_size);
            assert!(i < 20_000 || s.bytes_size > MB as u64 / 2, "{i}: {}", s.bytes_size);
        }
    }
    // The cache is shrunk on the next insert after exceeding the limit.
    assert!(max_size <= MB as u64 / 4 * 5, "{max_size}");
    let found: Vec<_> = (0..GROUPS).filter(|i| get(&c, "labels", &format!("group{i}")) == Some(*i)).collect();
    assert_eq!(found.len() as u64, stats(&c).entries_count);
    assert!(found.len() > 8_000, "{}", found.len());
}

/// The tracked size must match the contents after all the kinds of changes.
#[test]
fn total_size_is_tracked() {
    let c = TsidCache::new(MB);
    let check = || assert_eq!(c.size_bytes.load(Relaxed) as u64, stats(&c).bytes_size);
    for i in 0..30_000 {
        set(&c, &format!("host{}", i % 1000), &format!("group{i}"), i);
    }
    check();
    c.rotate();
    assert!(get(&c, "host999", "group29999").is_some());
    check();
    c.rotate();
    check();
    assert_eq!(stats(&c).entries_count, 1);
    c.reset();
    check();
    assert_eq!(stats(&c).bytes_size, 0);
}

/// Eviction of some series mustn't slow down the remaining ones.
#[test]
fn registrations_survive_eviction_of_other_series() {
    let c = TsidCache::new(MB);
    let h = hash(b"labels");
    (0..20).for_each(|i| set(&c, "labels", &format!("group{i}"), i));
    c.set_registered(h, b"labels", b"group15", 15, (Some(100), Some(2400)));
    c.rotate();
    (10..20).for_each(|i| assert_eq!(get(&c, "labels", &format!("group{i}")), Some(i)));
    c.rotate();
    assert_eq!(stats(&c).entries_count, 10);
    (10..20).for_each(|i| assert_eq!(get(&c, "labels", &format!("group{i}")), Some(i)));
    let is_registered = |series: &Series| series.is_registered_for_date(100) && series.is_registered_for_hour(2400);
    assert_eq!(c.get(h, b"labels", b"group15", is_registered), Some(true));
    assert_eq!(c.get(h, b"labels", b"group16", is_registered), Some(false));
}

#[test]
fn save_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache").join("metricName_tsid");
    let c = TsidCache::load(&path, 100 * MB);
    // Multiple blocks
    for i in 0..20_000 {
        set(&c, &format!("some_label_with_unique_value_{}", i / 3), &format!("group{}", i % 3), i);
    }
    for _ in 0..2 {
        c.must_save(&path);
        let loaded = TsidCache::load(&path, 100 * MB);
        for i in 0..20_000 {
            let labels = format!("some_label_with_unique_value_{}", i / 3);
            assert_eq!(get(&loaded, &labels, &format!("group{}", i % 3)), Some(i));
        }
        assert_eq!(stats(&loaded).entries_count, 20_000);
    }
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "temporary files must be removed");

    // Corrupted files are ignored.
    let file = path.join("tsids.bin");
    let data = std::fs::read(&file).unwrap();
    let mut corrupted = data.clone();
    corrupted[data.len() / 2] ^= 1;
    for bad in
        [&corrupted[..], &data[..data.len() - 8], &data[..data.len() / 2], &data[..10], b"", b"other-format-file"]
    {
        std::fs::write(&file, bad).unwrap();
        assert_eq!(stats(&TsidCache::load(&path, 100 * MB)).entries_count, 0);
    }
}

/// A cache written by Go is ignored and then replaced.
#[test]
fn load_cache_written_by_go() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("metricName_tsid");
    let go_cache = fastcache::Cache::new(MB);
    go_cache.set(b"labels", b"value");
    go_cache.save_to_file(&path).unwrap();
    let c = TsidCache::load(&path, MB);
    assert_eq!(stats(&c).entries_count, 0);
    set(&c, "labels", "group", 1);
    c.must_save(&path);
    assert!(fastcache::Cache::load_from_file(&path).is_err());
    assert_eq!(get(&TsidCache::load(&path, MB), "labels", "group"), Some(1));
}
