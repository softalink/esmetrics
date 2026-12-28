use super::*;
use crate::storage::index_key::marshal_common_prefix;
use crate::storage::metric_name::Tag;
use crate::testutil::tenant;

fn row(ns_prefix: u8, key: &str, value: &str, metric_ids: &[u64]) -> Vec<u8> {
    let mut dst = Vec::new();
    marshal_common_prefix(&mut dst, ns_prefix, tenant());
    if ns_prefix == NS_PREFIX_DATE_TAG_TO_METRIC_IDS {
        dst.extend_from_slice(&1_234_567_901_233_u64.to_be_bytes());
    }
    Tag { key: key.into(), value: value.into() }.marshal(&mut dst);
    dst.extend(metric_ids.iter().flat_map(|id| id.to_be_bytes()));
    dst
}

/// A tag->metricIDs row.
fn x(key: &str, value: &str, metric_ids: &[u64]) -> Vec<u8> {
    row(NS_PREFIX_TAG_TO_METRIC_IDS, key, value, metric_ids)
}

/// A (date,tag)->metricIDs row.
fn y(key: &str, value: &str, metric_ids: &[u64]) -> Vec<u8> {
    row(NS_PREFIX_DATE_TAG_TO_METRIC_IDS, key, value, metric_ids)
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
    assert!(are_items_sorted(&data, &block_items), "source items aren't sorted");
    super::merge_tag_to_metric_ids_rows(&mut data, &mut block_items);
    assert!(are_items_sorted(&data, &block_items), "result items aren't sorted");
    let result: Vec<_> = block_items.iter().map(|item| item.bytes(&data)).collect();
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
        &[x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), x("", "", &[0])],
        &[x("", "", &[0]), x("", "", &[0]), x("", "", &[0])],
    );
    f(
        &[x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), y("", "", &[0]), y("", "", &[0]), y("", "", &[0])],
        &[x("", "", &[0]), x("", "", &[0]), y("", "", &[0]), y("", "", &[0])],
    );
    f(
        &[x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), s("xyz")],
        &[x("", "", &[0]), x("", "", &[0]), s("xyz")],
    );
    f(
        &[s("\x00asdf"), x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), x("", "", &[0])],
        &[s("\x00asdf"), x("", "", &[0]), x("", "", &[0])],
    );
    f(
        &[s("\x00asdf"), y("", "", &[0]), y("", "", &[0]), y("", "", &[0]), y("", "", &[0])],
        &[s("\x00asdf"), y("", "", &[0]), y("", "", &[0])],
    );
    f(
        &[s("\x00asdf"), x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), x("", "", &[0]), s("xyz")],
        &[s("\x00asdf"), x("", "", &[0]), s("xyz")],
    );
    f(
        &[s("\x00asdf"), x("", "", &[0]), x("", "", &[0]), y("", "", &[0]), y("", "", &[0]), s("xyz")],
        &[s("\x00asdf"), x("", "", &[0]), y("", "", &[0]), s("xyz")],
    );
    f(
        &[s("\x00asdf"), x("", "", &[1]), x("", "", &[2]), x("", "", &[3]), x("", "", &[4]), s("xyz")],
        &[s("\x00asdf"), x("", "", &[1, 2, 3, 4]), s("xyz")],
    );
    f(
        &[s("\x00asdf"), x("", "", &[1]), x("", "", &[2]), x("", "", &[3]), x("", "", &[4])],
        &[s("\x00asdf"), x("", "", &[1, 2, 3]), x("", "", &[4])],
    );
    f(
        &[
            s("\x00asdf"),
            x("", "", &[1]),
            x("", "", &[2, 3, 4]),
            x("", "", &[2, 3, 4, 5]),
            x("", "", &[3, 5]),
            s("foo"),
        ],
        &[s("\x00asdf"), x("", "", &[1, 2, 3, 4, 5]), s("foo")],
    );
    f(
        &[
            s("\x00asdf"),
            x("", "", &[1]),
            x("", "a", &[2, 3, 4]),
            x("", "a", &[2, 3, 4, 5]),
            x("", "b", &[3, 5]),
            s("foo"),
        ],
        &[s("\x00asdf"), x("", "", &[1]), x("", "a", &[2, 3, 4, 5]), x("", "b", &[3, 5]), s("foo")],
    );
    f(
        &[
            s("\x00asdf"),
            x("", "", &[1]),
            x("x", "a", &[2, 3, 4]),
            x("y", "", &[2, 3, 4, 5]),
            x("y", "x", &[3, 5]),
            s("foo"),
        ],
        &[
            s("\x00asdf"),
            x("", "", &[1]),
            x("x", "a", &[2, 3, 4]),
            x("y", "", &[2, 3, 4, 5]),
            x("y", "x", &[3, 5]),
            s("foo"),
        ],
    );
    f(
        &[s("\x00asdf"), x("sdf", "aa", &[1, 1, 3]), x("sdf", "aa", &[1, 2]), s("foo")],
        &[s("\x00asdf"), x("sdf", "aa", &[1, 2, 3]), s("foo")],
    );
    f(
        &[s("\x00asdf"), x("sdf", "aa", &[1, 2, 2, 4]), x("sdf", "aa", &[1, 2, 3]), s("foo")],
        &[s("\x00asdf"), x("sdf", "aa", &[1, 2, 3, 4]), s("foo")],
    );

    // Construct big source chunks

    let metric_ids: Vec<u64> = (0..(MAX_METRIC_IDS_PER_ROW - 1) as u64).collect();
    f(
        &[
            s("\x00aa"),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &metric_ids),
            y("foo", "bar", &metric_ids),
            y("foo", "bar", &metric_ids),
            s("x"),
        ],
        &[s("\x00aa"), x("foo", "bar", &metric_ids), y("foo", "bar", &metric_ids), s("x")],
    );

    let metric_ids: Vec<u64> = (0..(MAX_METRIC_IDS_PER_ROW) as u64).collect();
    f(
        &[s("\x00aa"), x("foo", "bar", &metric_ids), x("foo", "bar", &metric_ids), s("x")],
        &[s("\x00aa"), x("foo", "bar", &metric_ids), x("foo", "bar", &metric_ids), s("x")],
    );

    let metric_ids: Vec<u64> = (0..(3 * MAX_METRIC_IDS_PER_ROW) as u64).collect();
    f(
        &[s("\x00aa"), x("foo", "bar", &metric_ids), x("foo", "bar", &metric_ids), s("x")],
        &[s("\x00aa"), x("foo", "bar", &metric_ids), x("foo", "bar", &metric_ids), s("x")],
    );
    f(
        &[
            s("\x00aa"),
            x("foo", "bar", &[0, 0, 1, 2, 3]),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &metric_ids),
            s("x"),
        ],
        &[
            s("\x00aa"),
            x("foo", "bar", &[0, 1, 2, 3]),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &metric_ids),
            s("x"),
        ],
    );

    // Check for duplicate metricIDs removal
    let metric_ids = vec![123; MAX_METRIC_IDS_PER_ROW - 1];
    f(
        &[
            s("\x00aa"),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &metric_ids),
            y("foo", "bar", &metric_ids),
            s("x"),
        ],
        &[s("\x00aa"), x("foo", "bar", &[123]), y("foo", "bar", &[123]), s("x")],
    );

    // Check fallback to the original items after merging, which result in incorrect ordering.
    let metric_ids = vec![123; MAX_METRIC_IDS_PER_ROW - 3];
    f(
        &[
            s("\x00aa"),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &[123, 123, 125]),
            x("foo", "bar", &[123, 124]),
            s("x"),
        ],
        &[
            s("\x00aa"),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &[123, 123, 125]),
            x("foo", "bar", &[123, 124]),
            s("x"),
        ],
    );
    f(
        &[
            s("\x00aa"),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &[123, 123, 125]),
            x("foo", "bar", &[123, 124]),
            y("foo", "bar", &[123, 124]),
        ],
        &[
            s("\x00aa"),
            x("foo", "bar", &metric_ids),
            x("foo", "bar", &[123, 123, 125]),
            x("foo", "bar", &[123, 124]),
            y("foo", "bar", &[123, 124]),
        ],
    );
    f(
        &[x("foo", "bar", &metric_ids), x("foo", "bar", &[123, 123, 125]), x("foo", "bar", &[123, 124])],
        &[x("foo", "bar", &metric_ids), x("foo", "bar", &[123, 123, 125]), x("foo", "bar", &[123, 124])],
    );
}

#[test]
fn remove_duplicate_metric_ids() {
    let f = |metric_ids: &[u64], expected: &[u64]| {
        let (mut data, mut items) = (Vec::new(), Vec::new());
        let mut w = RowsWriter {
            data: &mut data,
            items: &mut items,
            pending: &mut metric_ids.to_vec(),
            pending_prefix: b"prefix",
        };
        w.flush_pending_metric_ids();
        let got = data.strip_prefix(b"prefix").unwrap_or_default();
        assert_eq!(got.as_chunks().0.iter().map(|id| u64::from_be_bytes(*id)).collect::<Vec<_>>(), expected);
    };
    f(&[], &[]);
    f(&[123], &[123]);
    f(&[123, 123], &[123]);
    f(&[123, 123, 123], &[123]);
    f(&[123, 1234, 1235], &[123, 1234, 1235]);
    f(&[0, 1, 1, 2], &[0, 1, 2]);
    f(&[0, 0, 0, 1, 1, 2], &[0, 1, 2]);
    f(&[0, 1, 1, 2, 2], &[0, 1, 2]);
    f(&[0, 1, 2, 2], &[0, 1, 2]);
}

#[test]
fn invalid_rows_are_rejected() {
    let ns = NS_PREFIX_TAG_TO_METRIC_IDS;
    let err = |row: &[u8], ns_prefix| TagRow::new(row, ns_prefix).err().map(|e| e.to_string()).unwrap_or_default();
    let prefixed = |ns_prefix, tail: &[u8]| {
        let mut row = Vec::new();
        marshal_common_prefix(&mut row, ns_prefix, tenant());
        [&row, tail].concat()
    };
    assert!(err(b"", ns).starts_with("invalid tag->metricIDs row"));
    assert!(err(&y("a", "b", &[1]), ns).starts_with("invalid prefix"));
    assert!(
        err(&prefixed(NS_PREFIX_DATE_TAG_TO_METRIC_IDS, &[0]), NS_PREFIX_DATE_TAG_TO_METRIC_IDS)
            .starts_with("cannot unmarshal date")
    );
    assert!(err(&prefixed(ns, &[b'a', 1]), ns).starts_with("cannot unmarshal tag"));
    assert!(err(&x("a", "b", &[]), ns).starts_with("missing metricID"));
    assert!(err(&[&x("a", "b", &[1])[..], b"z"].concat(), ns).starts_with("invalid tail length"));
}
