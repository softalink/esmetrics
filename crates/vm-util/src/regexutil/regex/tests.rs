//! Ports of `regex_test.go`, generated from the Go file.
use super::Regex;

#[test]
fn new_regex_failure() {
    let f = |expr: &str| {
        assert!(Regex::new(expr).is_err(), "expecting non-nil error when parsing {expr:?}");
    };

    f("[foo");
    f("(foo");
    // Trigger syntax.ErrInvalidRepeatOp
    f("a{0,10000}");
}

#[test]
fn regex_match_string() {
    let f = |expr: &str, s: &str, expected: bool| {
        let r = Regex::new(expr).unwrap_or_else(|err| panic!("cannot parse {expr:?}: {err}"));
        assert_eq!(r.to_string(), expr, "unexpected string representation for {expr:?}");
        assert_eq!(r.match_string(s), expected, "matching {s:?} against regex={expr:?}");
    };

    f("", "", true);
    f("", "foo", true);
    f("foo", "", false);
    f(".*", "", true);
    f(".*", "foo", true);
    f(".+", "", false);
    f(".+", "foo", true);
    f("foo.*", "bar", false);
    f("foo.*", "foo", true);
    f("foo.*", "a foo", true);
    f("foo.*", "a foo a", true);
    f("foo.*", "foobar", true);
    f("foo.*", "a foobar", true);
    f("foo.+", "bar", false);
    f("foo.+", "foo", false);
    f("foo.+", "a foo", false);
    f("foo.+", "foobar", true);
    f("foo.+", "a foobar", true);
    f("foo|bar", "", false);
    f("foo|bar", "a", false);
    f("foo|bar", "foo", true);
    f("foo|bar", "a foo", true);
    f("foo|bar", "foo a", true);
    f("foo|bar", "a foo a", true);
    f("foo|bar", "bar", true);
    f("foo|bar", "foobar", true);
    f("foo(bar|baz)", "a", false);
    f("foo(bar|baz)", "foobar", true);
    f("foo(bar|baz)", "foobaz", true);
    f("foo(bar|baz)", "foobaza", true);
    f("foo(bar|baz)", "a foobaz a", true);
    f("foo(bar|baz)", "foobal", false);
    f("^foo|b(ar)$", "foo", true);
    f("^foo|b(ar)$", "foo a", true);
    f("^foo|b(ar)$", "a foo", false);
    f("^foo|b(ar)$", "bar", true);
    f("^foo|b(ar)$", "a bar", true);
    f("^foo|b(ar)$", "barz", false);
    f("^foo|b(ar)$", "ar", false);
    f(".*foo.*", "foo", true);
    f(".*foo.*", "afoobar", true);
    f(".*foo.*", "abc", false);
    f("foo.*bar.*", "foobar", true);
    f("foo.*bar.*", "foo_bar_", true);
    f("foo.*bar.*", "a foo bar baz", true);
    f("foo.*bar.*", "foobaz", false);
    f("foo.*bar.*", "baz foo", false);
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
    f("foo.+bar.+", "a foo_bar_", true);
    f("foo.+bar.+", "foobarbarx", true);
    f("foo.+bar.+", "foobarbar", false);
    f("foo.+bar.+", "foobaz", false);
    f("foo.+bar.+", "abc", false);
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

    f(".+;|;.+", ";", false);
    f(".+;|;.+", "foo", false);
    f(".+;|;.+", "foo;bar", true);
    f(".+;|;.+", "foo;", true);
    f(".+;|;.+", ";foo", true);
    f(".+foo|bar|baz.+", "foo", false);
    f(".+foo|bar|baz.+", "afoo", true);
    f(".+foo|bar|baz.+", "fooa", false);
    f(".+foo|bar|baz.+", "afooa", true);
    f(".+foo|bar|baz.+", "bar", true);
    f(".+foo|bar|baz.+", "abar", true);
    f(".+foo|bar|baz.+", "abara", true);
    f(".+foo|bar|baz.+", "bara", true);
    f(".+foo|bar|baz.+", "baz", false);
    f(".+foo|bar|baz.+", "baza", true);
    f(".+foo|bar|baz.+", "abaz", false);
    f(".+foo|bar|baz.+", "abaza", true);
    f(".+foo|bar|baz.+", "afoo|bar|baza", true);
    f(".+(foo|bar|baz).+", "bar", false);
    f(".+(foo|bar|baz).+", "bara", false);
    f(".+(foo|bar|baz).+", "abar", false);
    f(".+(foo|bar|baz).+", "abara", true);
    f(".+(foo|bar|baz).+", "afooa", true);
    f(".+(foo|bar|baz).+", "abaza", true);

    f(".*;|;.*", ";", true);
    f(".*;|;.*", "foo", false);
    f(".*;|;.*", "foo;bar", true);
    f(".*;|;.*", "foo;", true);
    f(".*;|;.*", ";foo", true);

    f("^bar", "foobarbaz", false);
    f("^foo", "foobarbaz", true);
    f("bar$", "foobarbaz", false);
    f("baz$", "foobarbaz", true);
    f("(bar$|^foo)", "foobarbaz", true);
    f("(bar$^boo)", "foobarbaz", false);
    f("foo(bar|baz)", "a fooxfoobaz a", true);
    f("foo(bar|baz)", "a fooxfooban a", false);
    f("foo(bar|baz)", "a fooxfooban foobar a", true);

    // Trigger syntax.ErrNestingDepth
    // See https://github.com/VictoriaMetrics/VictoriaLogs/issues/1112
    f("a{0,1000}", "a", true);

    // An alternation followed by `.+literal.+` must keep the alternation.
    // getOrValues() used to strip the leading alternation from the parsed
    // regexp in place, so NewRegex() saw only the `.+c.+` tail and took the
    // substring fast path.
    f("(a|b).+c.+", "axcx", true);
    f("(a|b).+c.+", "xcx", false);

    // \b, \B and ^ depend on the char before them, so they must be matched together with the preceding prefix.
    f("error\\b", "error found", true);
    f("error\\b", "errors found", false);
    f("error\\b", "errors and error", true);
    f("foo\\Bbar", "a foobar", true);
    f("foo\\B", "foo bar", false);
    f("a(^foo|bar$)z", "afooz", false);
}

#[test]
fn get_literals() {
    let f = |expr: &str, expected: &[&str]| {
        let r = Regex::new(expr).unwrap_or_else(|err| panic!("cannot parse {expr:?}: {err}"));
        assert_eq!(r.get_literals(), expected, "literals of {expr:?}");
    };

    f("", &[]);
    f("foo bar baz", &["foo bar baz"]);
    f("foo.*bar(a|b)baz.+", &["foo", "bar", "baz"]);
    f("(foo[ab](?:bar))", &["foo", "bar"]);
    f("foo|bar", &[]);
    f("(?i)foo", &[]);
    f("foo((?i)bar)baz", &["foo", "baz"]);
    f("((foo|bar)baz xxx(?:yzabc))", &["baz xxxyzabc"]);
    f("((foo|bar)baz xxx(?:yzabc)*)", &["baz xxx"]);
    f("((foo|bar)baz? xxx(?:yzabc)*)", &["ba", " xxx"]);
}
