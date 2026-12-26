use super::{flags, parse};

/// The expected strings were printed by Go 1.27 `syntax.Parse(..).Simplify().String()`.
#[test]
fn errors_use_go_messages() {
    let f = |expr: &str, expected: &str| {
        assert_eq!(parse(expr, flags::PERL).unwrap_err().to_string(), expected, "{expr:?}");
    };
    f("[foo", "error parsing regexp: missing closing ]: `[foo`");
    f("(foo", "error parsing regexp: missing closing ): `(foo`");
    f("foo)", "error parsing regexp: unexpected ): `foo)`");
    f("a{0,10000}", "error parsing regexp: invalid repeat count: `{0,10000}`");
    f("a**", "error parsing regexp: invalid nested repetition operator: `**`");
    f("*", "error parsing regexp: missing argument to repetition operator: `*`");
    f(r"a\", "error parsing regexp: trailing backslash at end of expression: ``");
}

/// Like Go 1.25+, `C` includes the unassigned code points.
#[test]
fn other_category_includes_unassigned() {
    let ranges = |expr: &str| parse(expr, flags::PERL).unwrap().rune;
    let contains = |r: &[u32], c: u32| r.as_chunks::<2>().0.iter().any(|p| p[0] <= c && c <= p[1]);
    assert!(contains(&ranges(r"\pC"), 0x378));
    assert!(!contains(&ranges(r"\PC"), 0x378));
}
