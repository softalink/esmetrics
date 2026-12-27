//! The tables of `recording_test.go`, which a script converted.
use super::recording_test::{check_exec, check_exec_range};
use super::*;

#[test]
fn recording_rule_exec() {
    check_exec(
        "foo",
        &[],
        vec![vec![with_values(&[10.0], &[("__name__", "bar")])]],
        vec![vec![series(&[10.0], &[("__name__", "foo")])]],
    );

    check_exec(
        "foobarbaz",
        &[],
        vec![
            vec![
                with_values(&[1.0], &[("__name__", "foo"), ("job", "foo")]),
                with_values(&[2.0], &[("__name__", "bar"), ("job", "bar")]),
            ],
            vec![with_values(&[10.0], &[("__name__", "foo"), ("job", "foo")])],
            vec![with_values(&[10.0], &[("__name__", "foo"), ("job", "bar")])],
        ],
        vec![
            vec![
                series(&[1.0], &[("__name__", "foobarbaz"), ("job", "foo")]),
                series(&[2.0], &[("__name__", "foobarbaz"), ("job", "bar")]),
            ],
            vec![
                series(&[10.0], &[("__name__", "foobarbaz"), ("job", "foo")]),
                series(&[STALE_NAN], &[("__name__", "foobarbaz"), ("job", "bar")]),
            ],
            vec![
                series(&[10.0], &[("__name__", "foobarbaz"), ("job", "bar")]),
                series(&[STALE_NAN], &[("__name__", "foobarbaz"), ("job", "foo")]),
            ],
        ],
    );

    check_exec(
        "job:foo",
        &[("source", "test"), ("empty_label", ""), ("pod", "")],
        vec![vec![
            with_values(&[2.0], &[("__name__", "foo"), ("job", "foo"), ("pod", "vmalert-0")]),
            with_values(&[1.0], &[("__name__", "bar"), ("job", "bar"), ("source", "origin"), ("pod", "vmalert-1")]),
            with_values(&[1.0], &[("__name__", "baz"), ("job", "baz"), ("source", "test")]),
        ]],
        vec![vec![
            series(&[2.0], &[("__name__", "job:foo"), ("job", "foo"), ("source", "test")]),
            series(
                &[1.0],
                &[("__name__", "job:foo"), ("job", "bar"), ("source", "test"), ("exported_source", "origin")],
            ),
            series(&[1.0], &[("__name__", "job:foo"), ("job", "baz"), ("source", "test")]),
        ]],
    );

    // label values with ',' and '=' must be kept as is in stale markers
    check_exec(
        "foo",
        &[],
        vec![vec![with_values(&[1.0], &[("__name__", "bar"), ("path", "/api?a=b,c=d"), ("job", "foo")])], vec![]],
        vec![
            vec![series(&[1.0], &[("__name__", "foo"), ("path", "/api?a=b,c=d"), ("job", "foo")])],
            vec![series(&[STALE_NAN], &[("__name__", "foo"), ("path", "/api?a=b,c=d"), ("job", "foo")])],
        ],
    );
}

#[test]
fn recording_rule_exec_range() {
    check_exec_range(
        "foo",
        &[],
        vec![with_values(&[10.0, 20.0, 30.0], &[("__name__", "bar")])],
        vec![series(&[10.0, 20.0, 30.0], &[("__name__", "foo")])],
    );

    check_exec_range(
        "foobarbaz",
        &[],
        vec![
            with_values(&[1.0], &[("__name__", "foo"), ("job", "foo")]),
            with_values(&[2.0, 3.0], &[("__name__", "bar"), ("job", "bar")]),
            with_values(&[4.0, 5.0, 6.0], &[("__name__", "baz"), ("job", "baz")]),
        ],
        vec![
            series(&[1.0], &[("__name__", "foobarbaz"), ("job", "foo")]),
            series(&[2.0, 3.0], &[("__name__", "foobarbaz"), ("job", "bar")]),
            series(&[4.0, 5.0, 6.0], &[("__name__", "foobarbaz"), ("job", "baz")]),
        ],
    );

    check_exec_range(
        "job:foo",
        &[("source", "test")],
        vec![
            with_values(&[2.0], &[("__name__", "foo"), ("job", "foo")]),
            with_values(&[1.0], &[("__name__", "bar"), ("job", "bar")]),
        ],
        vec![
            series(&[2.0], &[("__name__", "job:foo"), ("job", "foo"), ("source", "test")]),
            series(&[1.0], &[("__name__", "job:foo"), ("job", "bar"), ("source", "test")]),
        ],
    );
}
