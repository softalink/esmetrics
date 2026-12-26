use super::non_utf8_table::CASES;
use crate::{Expr, Node, optimize, parse, prettify, visit_all};

/// The label names and values of all the filters of `e`.
fn label_filters(e: &Expr) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut values = Vec::new();
    visit_all(e, &mut |node| {
        if let Node::Expr(Expr::Metric(me)) = node {
            let filters = me.label_filterss.iter().flatten();
            values.extend(filters.map(|lf| (lf.label.clone(), lf.value.clone())));
        }
    });
    values
}

#[test]
fn non_utf8_literals_match_go() {
    let mut failures = Vec::new();
    let mut check = |what: &str, query: &str, got: Option<String>, want: Option<&str>| {
        if got.as_deref() != want {
            failures.push(format!("{what}({query}): got {got:?}; want {want:?}"));
        }
    };
    for case in CASES {
        let q = case.query;
        let parsed = parse(q);
        check("parse", q, parsed.as_ref().ok().map(ToString::to_string), case.parsed);
        if let Ok(e) = parsed {
            let optimized = optimize(&e);
            check("optimize", q, Some(optimized.to_string()), case.optimized);
            let got: Vec<_> = label_filters(&e).into_iter().map(|(_, value)| value).collect();
            let got = format!("{got:?}");
            let want = format!("{:?}", case.values);
            check("values", q, Some(got), Some(&want));
            let got = format!("{:?}", label_filters(&optimized));
            let want = format!("{:?}", case.optimized_filters);
            check("optimized filters", q, Some(got), Some(&want));
        }
        if let Some(want) = case.prettified {
            check("prettify", q, prettify(q).ok(), Some(want));
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn non_utf8_regexp_is_rejected() {
    let err = parse(r#"foo{a=~"\xff"}"#).unwrap_err().to_string();
    let want = "invalid regexp in a=\"\\xff\": error parsing regexp: invalid UTF-8: `\u{fffd})$`";
    assert!(err.ends_with(want), "{err}");
}
