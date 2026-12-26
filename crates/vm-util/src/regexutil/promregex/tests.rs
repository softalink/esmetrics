//! Ports of `promregex_test.go`, generated from the Go file.
use super::PromRegex;
use crate::regexutil::compile;

#[test]
fn prom_regex_parse_failure() {
    let f = |expr: &str| {
        assert!(PromRegex::new(expr).is_err(), "expecting non-nil error for expr={expr}");
    };

    f("fo[bar");
    f("foo(bar");
    // Anchoring the simplified expr exceeds the nesting limit
    f("a{0,500}");
    // Anchoring the original expr exceeds the nesting limit
    f(&("(".repeat(998) + "a{0,500}" + &")".repeat(998)));
}

#[test]
fn prom_regex() {
    let f = |expr: &str, s: &str, expected: bool| {
        let pr = PromRegex::new(expr).unwrap_or_else(|err| panic!("unexpected error: {err}"));
        assert_eq!(pr.to_string(), expr, "unexpected string representation for {expr:?}");
        assert_eq!(pr.match_string(s), expected, "matching {expr:?} against {s:?}");

        // Make sure the result is the same for the regular regexp.
        let anchored = format!("^(?:{expr})$");
        let re = compile(&anchored).unwrap();
        assert_eq!(re.is_match(s), expected, "sanity check of {anchored:?} against {s:?}");
    };

    f("", "", true);
    f("", "foo", false);
    f("foo", "", false);
    f(".*", "", true);
    f(".*", "foo", true);
    f(".+", "", false);
    f(".+", "foo", true);
    f("foo.*", "bar", false);
    f("foo.*", "foo", true);
    f("foo.*", "foobar", true);
    f("foo.+", "bar", false);
    f("foo.+", "foo", false);
    f("foo.+", "foobar", true);
    f("foo|bar", "", false);
    f("foo|bar", "a", false);
    f("foo|bar", "foo", true);
    f("foo|bar", "bar", true);
    f("foo|bar", "foobar", false);
    f("foo(bar|baz)", "a", false);
    f("foo(bar|baz)", "foobar", true);
    f("foo(bar|baz)", "foobaz", true);
    f("foo(bar|baz)", "foobaza", false);
    f("foo(bar|baz)", "foobal", false);
    f("^foo|b(ar)$", "foo", true);
    f("^foo|b(ar)$", "bar", true);
    f("^foo|b(ar)$", "ar", false);
    f(".*foo.*", "foo", true);
    f(".*foo.*", "afoobar", true);
    f(".*foo.*", "abc", false);
    f("foo.*bar.*", "foobar", true);
    f("foo.*bar.*", "foo_bar_", true);
    f("foo.*bar.*", "foobaz", false);
    f(".+foo.+", "foo", false);
    f(".+foo.+", "afoobar", true);
    f(".+foo.+", "afoo", false);
    f(".+foo.+", "abc", false);
    // The literal appears first at the start of the string, but a later
    // occurrence still matches `.+foo.+`. The fast path must not stop at the
    // first occurrence.
    f(".+foo.+", "foofoox", true);
    f(".+foo.+", "xfoofoo", true);
    f(".+foo.+", "foofoo", false);
    f("foo.+bar.+", "foobar", false);
    f("foo.+bar.+", "foo_bar_", true);
    f("foo.+bar.+", "foobarbarx", true);
    f("foo.+bar.+", "foobarbar", false);
    f("foo.+bar.+", "foobaz", false);
    f(".+foo.*", "foo", false);
    f(".+foo.*", "afoo", true);
    f(".+foo.*", "afoobar", true);
    f(".*(a|b).*", "a", true);
    f(".*(a|b).*", "ax", true);
    f(".*(a|b).*", "xa", true);
    f(".*(a|b).*", "xay", true);
    f(".*(a|b).*", "xzy", false);
    f("^(?:true)$", "true", true);
    f("^(?:true)$", "false", false);

    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5297
    f(".+;|;.+", ";", false);
    f(".+;|;.+", "foo", false);
    f(".+;|;.+", "foo;bar", false);
    f(".+;|;.+", "foo;", true);
    f(".+;|;.+", ";foo", true);
    f(".+foo|bar|baz.+", "foo", false);
    f(".+foo|bar|baz.+", "afoo", true);
    f(".+foo|bar|baz.+", "fooa", false);
    f(".+foo|bar|baz.+", "afooa", false);
    f(".+foo|bar|baz.+", "bar", true);
    f(".+foo|bar|baz.+", "abar", false);
    f(".+foo|bar|baz.+", "abara", false);
    f(".+foo|bar|baz.+", "bara", false);
    f(".+foo|bar|baz.+", "baz", false);
    f(".+foo|bar|baz.+", "baza", true);
    f(".+foo|bar|baz.+", "abaz", false);
    f(".+foo|bar|baz.+", "abaza", false);
    f(".+foo|bar|baz.+", "afoo|bar|baza", false);
    f(".+(foo|bar|baz).+", "abara", true);
    f(".+(foo|bar|baz).+", "afooa", true);
    f(".+(foo|bar|baz).+", "abaza", true);

    f(".*;|;.*", ";", true);
    f(".*;|;.*", "foo", false);
    f(".*;|;.*", "foo;bar", false);
    f(".*;|;.*", "foo;", true);
    f(".*;|;.*", ";foo", true);

    // An alternation followed by `.*literal.*` or `.+literal.+` must keep
    // the alternation. getOrValues() used to strip the leading alternation from
    // the parsed regexp in place, so NewPromRegex() saw only the `.*c.*` tail
    // and took the substring fast path.
    f("(a|b).*c.*", "ac", true);
    f("(a|b).*c.*", "c", false);
    f("(a|b).+c.+", "axcx", true);
    f("(a|b).+c.+", "xcx", false);

    f(".*foo(bar|baz)", "fooxfoobaz", true);
    f(".*foo(bar|baz)", "fooxfooban", false);
    f(".*foo(bar|baz)", "fooxfooban foobar", true);

    // \b, \B and ^ depend on the char before them, so they must be matched together with the preceding prefix.
    f("foo\\b", "foo", true);
    f("foo\\b.*", "foo bar", true);
    f("foo\\b.*", "foobar", false);
    f("foo\\Bbar", "foobar", true);
    f("foo\\B.*", "foobar", true);
    f("foo\\B.*", "foo bar", false);
    f("fo\\Bo[x]*bar?", "foobar", true);
    f("a(^foo|bar$)z", "afooz", false);
}
