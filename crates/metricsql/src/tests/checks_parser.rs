//! The bodies of the parser, optimizer, prettifier and utils tests of the Go module.
use crate::ast::Expr;
use crate::metric_expr::{LabelFilter, MetricExpr};
use crate::optimizer::get_common_label_filters;
use crate::{
    expand_with_exprs, is_likely_invalid, is_supported_function, optimize, parse, prettify, pushdown_binary_op_filters,
    visit_all,
};

fn must_parse(q: &str) -> Expr {
    parse(q).unwrap_or_else(|err| panic!("unexpected error in parse({q}): {err}"))
}

pub(super) fn check_parse_success(s: &str, expected: &str) {
    assert_eq!(must_parse(s).to_string(), expected, "unexpected string constructed for {s}");
}

pub(super) fn check_parse_error(s: &str) {
    let result = parse(s);
    assert!(result.is_err(), "expecting non-nil error when parsing {s:?}; got {result:?}");
}

pub(super) fn check_pushdown_binary_op_filters(q: &str, filters: &str, expected: &str) {
    let e = must_parse(q);
    let original = e.to_string();
    let Expr::Metric(me) = must_parse(filters) else {
        panic!("filters={filters} must be a metrics expression");
    };
    assert!(me.label_filterss.len() <= 1, "filters={filters} mustn't contain 'or'");
    let lfs: &[LabelFilter] = me.label_filterss.first().map_or(&[], Vec::as_slice);
    let result = pushdown_binary_op_filters(e.clone(), lfs).to_string();
    assert_eq!(result, expected, "pushdown_binary_op_filters({q}, {filters})");
    assert_eq!(e.to_string(), original, "the original expression has been changed");
}

pub(super) fn check_get_common_label_filters(q: &str, expected: &str) {
    let lfs = get_common_label_filters(&must_parse(q));
    let mut me = MetricExpr::default();
    if !lfs.is_empty() {
        me.label_filterss = vec![lfs];
    }
    assert_eq!(Expr::Metric(me).to_string(), expected, "get_common_label_filters({q})");
}

pub(super) fn check_optimize(q: &str, expected: &str) {
    let e = must_parse(q);
    let original = e.to_string();
    let optimized = optimize(e.clone()).to_string();
    assert_eq!(optimized, expected, "unexpected optimized query for {q}");
    assert_eq!(e.to_string(), original, "the original expression has been changed");
}

pub(super) fn check_prettify_error(s: &str) {
    assert!(prettify(s).is_err(), "expecting non-nil error for {s:?}");
}

pub(super) fn check_prettify_ok_parse_error(s: &str, want_err: &str) {
    // check prettify ok
    // it should not check query for semantic errors
    let result = prettify(s).unwrap_or_else(|err| panic!("unexpected error when prettifying: {s:?}: {err}"));
    // Verify that the prettified result is failed to parse due to semantic error
    let err = parse(&result).expect_err("expecting non-nil error").to_string();
    assert!(err.contains(want_err), "unexpected error string:\ngot:\n{err:?}\nwant:\n{want_err:?}");
}

pub(super) fn check_prettify_success(s: &str, expected: &str) {
    let result = prettify(s).unwrap_or_else(|err| panic!("unexpected error when parsing {s:?}: {err}"));
    assert_eq!(result, expected, "unexpected query after prettifying {s:?}");
    // Verify that prettifying of the result gives the same result
    let result2 = prettify(&result).unwrap_or_else(|err| panic!("cannot parse prettified {s:?}: {err}"));
    assert_eq!(result2, result, "unexpected result after prettifying already prettified result");
    // Verify that the prettified result is successfully parsed into the same string as the original query
    assert_eq!(must_parse(&result).to_string(), must_parse(s).to_string(), "unexpected parse result for {s:?}");
}

pub(super) fn check_expand_with_exprs_success(q: &str, expected: &str) {
    for _ in 0..3 {
        let expanded =
            expand_with_exprs(q).unwrap_or_else(|err| panic!("unexpected error when expanding {q:?}: {err}"));
        assert_eq!(expanded, expected, "unexpected expanded expression for {q:?}");
    }
}

pub(super) fn check_expand_with_exprs_error(q: &str) {
    for _ in 0..3 {
        assert!(expand_with_exprs(q).is_err(), "expecting non-nil error when expanding {q:?}");
    }
}

pub(super) fn check_visit_all(q: &str, expected: &str) {
    let e = must_parse(q);
    let mut buf = String::new();
    visit_all(&e, &mut |node| {
        node.append_string(&mut buf);
        buf.push(',');
    });
    assert_eq!(buf, expected, "visit_all({q})");
}

pub(super) fn check_is_likely_invalid(q: &str, expected: bool) {
    assert_eq!(is_likely_invalid(&must_parse(q)), expected, "is_likely_invalid({q:?})");
}

pub(super) fn check_is_supported_function(s: &str, expected: bool) {
    assert_eq!(is_supported_function(s), expected, "is_supported_function({s:?})");
}
