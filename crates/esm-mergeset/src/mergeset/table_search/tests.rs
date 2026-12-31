use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use esm_testutil::with_go_timeout;

use super::*;
use crate::mergeset::testutil::{Rand, TestDir, counting_callback, open_table};

const ITEMS_COUNT: usize = 100_000;

#[test]
fn table_search_serial() {
    let dir = TestDir::new();
    let path = dir.path("table");
    let (tb, items) = new_test_table(&mut Rand::new(1), &path, ITEMS_COUNT);
    check_search(&tb, &items);
    tb.must_close();

    // Re-open the table and verify the search works.
    let tb = open_table(&path, None);
    check_search(&tb, &items);
    tb.must_close();
}

#[test]
fn table_search_concurrent() {
    fn check_concurrently(tb: &Table, items: &[String]) {
        with_go_timeout(Duration::from_secs(5), || {
            std::thread::scope(|s| {
                for _ in 0..5 {
                    s.spawn(|| check_search(tb, items));
                }
            });
        });
    }

    let dir = TestDir::new();
    let path = dir.path("table");
    let (tb, items) = new_test_table(&mut Rand::new(2), &path, ITEMS_COUNT);
    check_concurrently(&tb, &items);
    tb.must_close();

    // Re-open the table and verify the search works.
    let tb = open_table(&path, None);
    check_concurrently(&tb, &items);
    tb.must_close();
}

fn check_search(tb: &Table, items: &[String]) {
    let mut ts = TableSearch::new(tb, false);
    for key in
        ["", "123", "9", "892", "2384329", "fdsjflfdf", &items[0], &items[items.len() - 1], &items[items.len() / 2]]
    {
        ts.seek(key.as_bytes());
        for (n, item) in items.iter().enumerate().skip(items.partition_point(|item| item.as_str() < key)) {
            assert!(ts.next_item().unwrap(), "missing item {item:?} at position {n} when searching for {key:?}");
            assert!(ts.item() == item.as_bytes(), "unexpected item at position {n} when searching for {key:?}");
        }
        assert!(!ts.next_item().unwrap(), "superfluous item found when searching for {key:?}: {:?}", ts.item());
    }
    ts.must_close();
}

fn new_test_table(r: &mut Rand, path: &Path, items_count: usize) -> (Table, Vec<String>) {
    let (flushes, flush_callback) = counting_callback();
    let tb = open_table(path, Some(flush_callback));
    let mut items = Vec::with_capacity(items_count);
    for i in 0..items_count {
        let item = format!("{}:{i}", r.intn(1_000_000_000));
        tb.add_items([item.as_bytes()]);
        items.push(item);
    }
    tb.debug_flush();
    assert!(flushes.load(Ordering::Relaxed) > 0, "unexpected zero flushes for itemsCount={items_count}");
    items.sort_unstable();
    (tb, items)
}

#[test]
fn first_item_with_prefix() {
    let dir = TestDir::new();
    let tb = open_table(&dir.path("table"), None);
    tb.add_items([&b"foo1"[..], b"foo2", b"bar", b"xyz"]);
    tb.debug_flush();
    let mut ts = TableSearch::new(&tb, false);
    assert!(ts.first_item_with_prefix(b"foo").unwrap());
    assert_eq!(ts.item(), b"foo1");
    assert!(ts.next_item().unwrap());
    assert_eq!(ts.item(), b"foo2");
    assert!(!ts.first_item_with_prefix(b"foo3").unwrap());
    assert!(!ts.first_item_with_prefix(b"z").unwrap());
    // The search is usable after EOF.
    assert!(ts.first_item_with_prefix(b"").unwrap());
    assert_eq!(ts.item(), b"bar");
}
