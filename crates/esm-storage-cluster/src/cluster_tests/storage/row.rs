//! `TestMergeTagToMetricIDsRows` of the cluster version. The table is converted from the Go file by a script.
use esm_mergeset::Item;

use crate::storage::index_db::row::{self, MAX_METRIC_IDS_PER_ROW};
use crate::storage::index_key::{
    NS_PREFIX_DATE_TAG_TO_METRIC_IDS, NS_PREFIX_TAG_TO_METRIC_IDS, marshal_common_prefix, marshal_tag_value,
};
use crate::testutil::tenant_with_ids;

fn marshal_row(ns_prefix: u8, tenant: (u32, u32), key: &str, value: &str, metric_ids: &[u64]) -> Vec<u8> {
    let mut dst = Vec::new();
    marshal_common_prefix(&mut dst, ns_prefix, tenant_with_ids(tenant.0, tenant.1));
    if ns_prefix == NS_PREFIX_DATE_TAG_TO_METRIC_IDS {
        dst.extend_from_slice(&1_234_567_901_233_u64.to_be_bytes());
    }
    marshal_tag_value(&mut dst, key.as_bytes());
    marshal_tag_value(&mut dst, value.as_bytes());
    dst.extend(metric_ids.iter().flat_map(|id| id.to_be_bytes()));
    dst
}

/// A tag->metricIDs row.
fn x(tenant: (u32, u32), key: &str, value: &str, metric_ids: &[u64]) -> Vec<u8> {
    marshal_row(NS_PREFIX_TAG_TO_METRIC_IDS, tenant, key, value, metric_ids)
}

/// A (date,tag)->metricIDs row.
fn y(tenant: (u32, u32), key: &str, value: &str, metric_ids: &[u64]) -> Vec<u8> {
    marshal_row(NS_PREFIX_DATE_TAG_TO_METRIC_IDS, tenant, key, value, metric_ids)
}

/// An arbitrary row.
fn s(row: &str) -> Vec<u8> {
    row.into()
}

fn f(items: &[Vec<u8>], expected: &[Vec<u8>]) {
    let mut data = Vec::new();
    let mut block_items = Vec::new();
    for item in items {
        let start = data.len() as u32;
        data.extend_from_slice(item);
        block_items.push(Item { start, end: data.len() as u32 });
    }
    assert!(items.is_sorted(), "source items aren't sorted");
    row::merge_tag_to_metric_ids_rows(&mut data, &mut block_items);
    let result: Vec<_> = block_items.iter().map(|item| item.bytes(&data)).collect();
    assert!(result.is_sorted(), "result items aren't sorted");
    // The items must be stored one after another without gaps.
    assert_eq!(result.concat(), data);
    assert_eq!(result, expected);
}

#[test]
fn merge_tag_to_metric_ids_rows() {
    f(&[], &[]);
    f(&[], &[]);
    f(&[s("foo")], &[s("foo")]);
    f(&[s("a"), s("b"), s("c"), s("def")], &[s("a"), s("b"), s("c"), s("def")]);
    f(&[s("\x00"), s("\x00b"), s("\x00c"), s("\x00def")], &[s("\x00"), s("\x00b"), s("\x00c"), s("\x00def")]);
    f(
        &[x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0])],
        &[x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0])],
    );
    f(
        &[
            x((1, 2), "", "", &[0]),
            x((1, 2), "", "", &[0]),
            x((1, 2), "", "", &[0]),
            y((1, 2), "", "", &[0]),
            y((1, 2), "", "", &[0]),
            y((1, 2), "", "", &[0]),
        ],
        &[x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), y((1, 2), "", "", &[0]), y((1, 2), "", "", &[0])],
    );
    f(
        &[x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), s("xyz")],
        &[x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0]), s("xyz")],
    );
    f(
        &[
            s("\x00asdf"),
            x((1, 2), "", "", &[0]),
            x((1, 2), "", "", &[0]),
            x((1, 2), "", "", &[0]),
            x((1, 2), "", "", &[0]),
        ],
        &[s("\x00asdf"), x((1, 2), "", "", &[0]), x((1, 2), "", "", &[0])],
    );
    f(
        &[
            s("\x00asdf"),
            y((1, 2), "", "", &[0]),
            y((1, 2), "", "", &[0]),
            y((1, 2), "", "", &[0]),
            y((1, 2), "", "", &[0]),
        ],
        &[s("\x00asdf"), y((1, 2), "", "", &[0]), y((1, 2), "", "", &[0])],
    );
    f(
        &[
            s("\x00asdf"),
            x((3, 1), "", "", &[0]),
            x((3, 1), "", "", &[0]),
            x((3, 1), "", "", &[0]),
            x((3, 1), "", "", &[0]),
            s("xyz"),
        ],
        &[s("\x00asdf"), x((3, 1), "", "", &[0]), s("xyz")],
    );
    f(
        &[
            s("\x00asdf"),
            x((3, 1), "", "", &[0]),
            x((3, 1), "", "", &[0]),
            y((3, 1), "", "", &[0]),
            y((3, 1), "", "", &[0]),
            s("xyz"),
        ],
        &[s("\x00asdf"), x((3, 1), "", "", &[0]), y((3, 1), "", "", &[0]), s("xyz")],
    );
    f(
        &[
            s("\x00asdf"),
            x((4, 2), "", "", &[1]),
            x((4, 2), "", "", &[2]),
            x((4, 2), "", "", &[3]),
            x((4, 2), "", "", &[4]),
            s("xyz"),
        ],
        &[s("\x00asdf"), x((4, 2), "", "", &[1, 2, 3, 4]), s("xyz")],
    );
    f(
        &[
            s("\x00asdf"),
            x((1, 1), "", "", &[1]),
            x((1, 1), "", "", &[2]),
            x((1, 1), "", "", &[3]),
            x((1, 1), "", "", &[4]),
        ],
        &[s("\x00asdf"), x((1, 1), "", "", &[1, 2, 3]), x((1, 1), "", "", &[4])],
    );
    f(
        &[
            s("\x00asdf"),
            x((2, 2), "", "", &[1]),
            x((2, 2), "", "", &[2, 3, 4]),
            x((2, 2), "", "", &[2, 3, 4, 5]),
            x((2, 2), "", "", &[3, 5]),
            s("foo"),
        ],
        &[s("\x00asdf"), x((2, 2), "", "", &[1, 2, 3, 4, 5]), s("foo")],
    );
    f(
        &[
            s("\x00asdf"),
            x((3, 3), "", "", &[1]),
            x((3, 3), "", "a", &[2, 3, 4]),
            x((3, 3), "", "a", &[2, 3, 4, 5]),
            x((3, 3), "", "b", &[3, 5]),
            s("foo"),
        ],
        &[
            s("\x00asdf"),
            x((3, 3), "", "", &[1]),
            x((3, 3), "", "a", &[2, 3, 4, 5]),
            x((3, 3), "", "b", &[3, 5]),
            s("foo"),
        ],
    );
    f(
        &[
            s("\x00asdf"),
            x((2, 4), "", "", &[1]),
            x((2, 4), "x", "a", &[2, 3, 4]),
            x((2, 4), "y", "", &[2, 3, 4, 5]),
            x((2, 4), "y", "x", &[3, 5]),
            s("foo"),
        ],
        &[
            s("\x00asdf"),
            x((2, 4), "", "", &[1]),
            x((2, 4), "x", "a", &[2, 3, 4]),
            x((2, 4), "y", "", &[2, 3, 4, 5]),
            x((2, 4), "y", "x", &[3, 5]),
            s("foo"),
        ],
    );
    f(
        &[
            s("\x00asdf"),
            x((2, 4), "x", "a", &[1]),
            x((2, 5), "x", "a", &[2, 3, 4]),
            x((3, 4), "x", "a", &[2, 3, 4, 5]),
            x((3, 4), "x", "b", &[3, 5]),
            x((3, 4), "x", "b", &[5, 6]),
            s("foo"),
        ],
        &[
            s("\x00asdf"),
            x((2, 4), "x", "a", &[1]),
            x((2, 5), "x", "a", &[2, 3, 4]),
            x((3, 4), "x", "a", &[2, 3, 4, 5]),
            x((3, 4), "x", "b", &[3, 5, 6]),
            s("foo"),
        ],
    );
    f(
        &[s("\x00asdf"), x((2, 2), "sdf", "aa", &[1, 1, 3]), x((2, 2), "sdf", "aa", &[1, 2]), s("foo")],
        &[s("\x00asdf"), x((2, 2), "sdf", "aa", &[1, 2, 3]), s("foo")],
    );
    f(
        &[s("\x00asdf"), x((3, 2), "sdf", "aa", &[1, 2, 2, 4]), x((3, 2), "sdf", "aa", &[1, 2, 3]), s("foo")],
        &[s("\x00asdf"), x((3, 2), "sdf", "aa", &[1, 2, 3, 4]), s("foo")],
    );

    // Construct big source chunks
    let metric_ids: Vec<u64> = (0..(MAX_METRIC_IDS_PER_ROW as u64 - 1)).collect();
    f(
        &[
            s("\x00aa"),
            x((3, 2), "foo", "bar", &metric_ids),
            x((3, 2), "foo", "bar", &metric_ids),
            y((2, 3), "foo", "bar", &metric_ids),
            y((2, 3), "foo", "bar", &metric_ids),
            s("x"),
        ],
        &[s("\x00aa"), x((3, 2), "foo", "bar", &metric_ids), y((2, 3), "foo", "bar", &metric_ids), s("x")],
    );

    let metric_ids: Vec<u64> = (0..(MAX_METRIC_IDS_PER_ROW as u64)).collect();
    f(
        &[s("\x00aa"), x((3, 2), "foo", "bar", &metric_ids), x((3, 2), "foo", "bar", &metric_ids), s("x")],
        &[s("\x00aa"), x((3, 2), "foo", "bar", &metric_ids), x((3, 2), "foo", "bar", &metric_ids), s("x")],
    );

    let metric_ids: Vec<u64> = (0..(3 * MAX_METRIC_IDS_PER_ROW as u64)).collect();
    f(
        &[s("\x00aa"), x((3, 2), "foo", "bar", &metric_ids), x((3, 2), "foo", "bar", &metric_ids), s("x")],
        &[s("\x00aa"), x((3, 2), "foo", "bar", &metric_ids), x((3, 2), "foo", "bar", &metric_ids), s("x")],
    );
    f(
        &[
            s("\x00aa"),
            x((3, 2), "foo", "bar", &[0, 0, 1, 2, 3]),
            x((3, 2), "foo", "bar", &metric_ids),
            x((3, 2), "foo", "bar", &metric_ids),
            s("x"),
        ],
        &[
            s("\x00aa"),
            x((3, 2), "foo", "bar", &[0, 1, 2, 3]),
            x((3, 2), "foo", "bar", &metric_ids),
            x((3, 2), "foo", "bar", &metric_ids),
            s("x"),
        ],
    );

    // Check for duplicate metricIDs removal
    let metric_ids = vec![123; MAX_METRIC_IDS_PER_ROW - 1];
    f(
        &[
            s("\x00aa"),
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &metric_ids),
            y((1, 1), "foo", "bar", &metric_ids),
            s("x"),
        ],
        &[s("\x00aa"), x((1, 2), "foo", "bar", &[123]), y((1, 1), "foo", "bar", &[123]), s("x")],
    );

    // Check fallback to the original items after merging, which result in incorrect ordering.
    let metric_ids = vec![123; MAX_METRIC_IDS_PER_ROW - 3];
    f(
        &[
            s("\x00aa"),
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &[123, 123, 125]),
            x((1, 2), "foo", "bar", &[123, 124]),
            s("x"),
        ],
        &[
            s("\x00aa"),
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &[123, 123, 125]),
            x((1, 2), "foo", "bar", &[123, 124]),
            s("x"),
        ],
    );
    f(
        &[
            s("\x00aa"),
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &[123, 123, 125]),
            x((1, 2), "foo", "bar", &[123, 124]),
            y((1, 2), "foo", "bar", &[123, 124]),
        ],
        &[
            s("\x00aa"),
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &[123, 123, 125]),
            x((1, 2), "foo", "bar", &[123, 124]),
            y((1, 2), "foo", "bar", &[123, 124]),
        ],
    );
    f(
        &[
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &[123, 123, 125]),
            x((1, 2), "foo", "bar", &[123, 124]),
        ],
        &[
            x((1, 2), "foo", "bar", &metric_ids),
            x((1, 2), "foo", "bar", &[123, 123, 125]),
            x((1, 2), "foo", "bar", &[123, 124]),
        ],
    );
}
