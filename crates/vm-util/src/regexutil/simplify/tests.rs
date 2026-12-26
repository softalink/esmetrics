//! Ports of `regexutil_test.go`, generated from the Go file.

#[test]
fn get_or_values_regex() {
    let f = |s: &str, expected: &[&str]| {
        assert_eq!(super::get_or_values_regex(s), expected, "values for s={s:?}");
    };

    f("", &[""]);
    f("foo", &["foo"]);
    f("^foo$", &[]);
    f("|foo", &["", "foo"]);
    f("|foo|", &["", "", "foo"]);
    f("foo.+", &[]);
    f("foo.*", &[]);
    f(".*", &[]);
    f("foo|.*", &[]);
    f("(fo((o)))|(bar)", &["bar", "foo"]);
    f("foobar", &["foobar"]);
    f("z|x|c", &["c", "x", "z"]);
    f("foo|bar", &["bar", "foo"]);
    f("(foo|bar)", &["bar", "foo"]);
    f("(foo|bar)baz", &["barbaz", "foobaz"]);
    f("[a-z][a-z]", &[]);
    f("[a-d]", &["a", "b", "c", "d"]);
    f("x[a-d]we", &["xawe", "xbwe", "xcwe", "xdwe"]);
    f("foo(bar|baz)", &["foobar", "foobaz"]);
    f("foo(ba[rz]|(xx|o))", &["foobar", "foobaz", "fooo", "fooxx"]);
    f("foo(?:bar|baz)x(qwe|rt)", &["foobarxqwe", "foobarxrt", "foobazxqwe", "foobazxrt"]);
    f("foo(bar||baz)", &["foo", "foobar", "foobaz"]);
    f("(a|b|c)(d|e|f|0|1|2)(g|h|k|x|y|z)", &[]);
    f("(?i)foo", &[]);
    f("(?i)(foo|bar)", &[]);
    f("^foo|bar$", &[]);
    f("^(foo|bar)$", &[]);
    f("^a(foo|b(?:a|r))$", &[]);
    f("^a(foo$|b(?:a$|r))$", &[]);
    f("^a(^foo|bar$)z$", &[]);
}

#[test]
fn get_or_values_prom_regex() {
    let f = |s: &str, expected: &[&str]| {
        assert_eq!(super::get_or_values_prom_regex(s), expected, "values for s={s:?}");
    };

    f("", &[""]);
    f("foo", &["foo"]);
    f("^foo$", &["foo"]);
    f("|foo", &["", "foo"]);
    f("|foo|", &["", "", "foo"]);
    f("foo.+", &[]);
    f("foo.*", &[]);
    f(".*", &[]);
    f("foo|.*", &[]);
    f("(fo((o)))|(bar)", &["bar", "foo"]);
    f("foobar", &["foobar"]);
    f("z|x|c", &["c", "x", "z"]);
    f("foo|bar", &["bar", "foo"]);
    f("(foo|bar)", &["bar", "foo"]);
    f("(foo|bar)baz", &["barbaz", "foobaz"]);
    f("[a-z][a-z]", &[]);
    f("[a-d]", &["a", "b", "c", "d"]);
    f("x[a-d]we", &["xawe", "xbwe", "xcwe", "xdwe"]);
    f("foo(bar|baz)", &["foobar", "foobaz"]);
    f("foo(ba[rz]|(xx|o))", &["foobar", "foobaz", "fooo", "fooxx"]);
    f("foo(?:bar|baz)x(qwe|rt)", &["foobarxqwe", "foobarxrt", "foobazxqwe", "foobazxrt"]);
    f("foo(bar||baz)", &["foo", "foobar", "foobaz"]);
    f("(a|b|c)(d|e|f|0|1|2)(g|h|k|x|y|z)", &[]);
    f("(?i)foo", &[]);
    f("(?i)(foo|bar)", &[]);
    f("^foo|bar$", &["bar", "foo"]);
    f("^(foo|bar)$", &["bar", "foo"]);
    f("^a(foo|b(?:a|r))$", &["aba", "abr", "afoo"]);
    f("^a(foo$|b(?:a$|r))$", &["aba", "abr", "afoo"]);
    f("^a(^foo|bar$)z$", &[]);
}

#[test]
fn simplify_regex() {
    let f = |s: &str, expected_prefix: &str, expected_suffix: &str| {
        let (prefix, suffix) = super::simplify_regex(s);
        assert_eq!(prefix, expected_prefix, "unexpected prefix for s={s:?}");
        assert_eq!(suffix, expected_suffix, "unexpected suffix for s={s:?}");
    };

    f("", "", "");
    f(".*", "", "");
    f(".*(.*).*", "", "");
    f("foo.*", "foo", "");
    f(".*foo.*", "", "foo");
    f("^", "", "\\A");
    f("$", "", "(?-m:$)");
    f("^()$", "", "(?-m:\\A$)");
    f("^(?:)$", "", "(?-m:\\A$)");
    f("^foo|^bar$|baz", "", "(?-m:\\Afoo|\\Abar$|baz)");
    f("^(foo$|^bar)$", "", "(?-m:\\A(?:foo$|\\Abar)$)");
    f("^a(foo$|bar)$", "", "(?-m:\\Aa(?:foo$|bar)$)");
    f("^a(^foo|bar$)z$", "", "(?-m:\\Aa(?:\\Afoo|bar$)z$)");
    f("foobar", "foobar", "");
    f("foo$|^foobar", "", "(?-m:foo$|\\Afoobar)");
    f("^(foo$|^foobar)$", "", "(?-m:\\A(?:foo$|\\Afoobar)$)");
    f("foobar|foobaz", "fooba", "[rz]");
    f("(fo|(zar|bazz)|x)", "", "fo|zar|bazz|x");
    f("(тестЧЧ|тест)", "тест", "ЧЧ|");
    f("foo(bar|baz|bana)", "fooba", "[rz]|na");
    f("^foobar|foobaz", "", "\\Afoobar|foobaz");
    f("^foobar|^foobaz$", "", "(?-m:\\Afoobar|\\Afoobaz$)");
    f("foobar|foobaz", "fooba", "[rz]");
    f("(?:^foobar|^foobaz)aa.*", "", "(?:\\Afoobar|\\Afoobaz)aa");
    f("foo[bar]+", "foo", "[abr]+");
    f("foo[a-z]+", "foo", "[a-z]+");
    f("foo[bar]*", "foo", "[abr]*");
    f("foo[a-z]*", "foo", "[a-z]*");
    f("foo[x]+", "foo", "x+");
    f("foo[^x]+", "foo", "[^x]+");
    f("foo[x]*", "foo", "x*");
    f("foo[^x]*", "foo", "[^x]*");
    f("foo[x]*bar", "foo", "x*bar");
    f("fo\\Bo[x]*bar?", "", "fo\\Box*bar?");
    f("foo.+bar", "foo", "(?s:.+bar)");
    f("a(b|c.*).+", "a", "(?s:(?:b|c.*).+)");
    f("ab|ac", "a", "[bc]");
    f("(?i)xyz", "", "(?i:XYZ)");
    f("(?i)foo|bar", "", "(?i:FOO|BAR)");
    f("(?i)up.+x", "", "(?is:UP.+X)");
    f("(?smi)xy.*z$", "", "(?ims:XY.*Z$)");

    // test invalid regexps
    f("a(", "a(", "");
    f("a[", "a[", "");
    f("a[]", "a[]", "");
    f("a{", "a{", "");
    f("a{}", "a{}", "");
    f("invalid(regexp", "invalid(regexp", "");

    // The transformed regexp mustn't match aba
    f("a?(^ba|c)", "", "a?(?:\\Aba|c)");

    // The transformed regexp mustn't match barx
    f("(foo|bar$)x*", "", "(?-m:(?:foo|bar$)x*)");

    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5297
    f(".+;|;.+", "", "(?s:.+;|;.+)");
    f("^(.+);|;(.+)$", "", "(?s-m:\\A.+;|;.+$)");
    f("^(.+);$|^;(.+)$", "", "(?s-m:\\A.+;$|\\A;.+$)");
    f(".*;|;.*", "", "(?s:.*;|;.*)");
    f("^(.*);|;(.*)$", "", "(?s-m:\\A.*;|;.*$)");
    f("^(.*);$|^;(.*)$", "", "(?s-m:\\A.*;$|\\A;.*$)");
}

#[test]
fn simplify_prom_regex() {
    let f = |s: &str, expected_prefix: &str, expected_suffix: &str| {
        let (prefix, suffix) = super::simplify_prom_regex(s);
        assert_eq!(prefix, expected_prefix, "unexpected prefix for s={s:?}");
        assert_eq!(suffix, expected_suffix, "unexpected suffix for s={s:?}");
    };

    f("", "", "");
    f("^", "", "");
    f("$", "", "");
    f("^()$", "", "");
    f("^(?:)$", "", "");
    f("^foo|^bar$|baz", "", "foo|ba[rz]");
    f("^(foo$|^bar)$", "", "foo|bar");
    f("^a(foo$|bar)$", "a", "foo|bar");
    f("^a(^foo|bar$)z$", "", "(?-m:a(?:\\Afoo|bar$)z)");
    f("foobar", "foobar", "");
    f("foo$|^foobar", "foo", "|bar");
    f("^(foo$|^foobar)$", "foo", "|bar");
    f("foobar|foobaz", "fooba", "[rz]");
    f("(fo|(zar|bazz)|x)", "", "fo|zar|bazz|x");
    f("(тестЧЧ|тест)", "тест", "ЧЧ|");
    f("foo(bar|baz|bana)", "fooba", "[rz]|na");
    f("^foobar|foobaz", "fooba", "[rz]");
    f("^foobar|^foobaz$", "fooba", "[rz]");
    f("foobar|foobaz", "fooba", "[rz]");
    f("(?:^foobar|^foobaz)aa.*", "fooba", "(?s:[rz]aa.*)");
    f("foo[bar]+", "foo", "[abr]+");
    f("foo[a-z]+", "foo", "[a-z]+");
    f("foo[bar]*", "foo", "[abr]*");
    f("foo[a-z]*", "foo", "[a-z]*");
    f("foo[x]+", "foo", "x+");
    f("foo[^x]+", "foo", "[^x]+");
    f("foo[x]*", "foo", "x*");
    f("foo[^x]*", "foo", "[^x]*");
    f("foo[x]*bar", "foo", "x*bar");
    f("fo\\Bo[x]*bar?", "", "fo\\Box*bar?");
    f("foo.+bar", "foo", "(?s:.+bar)");
    f("a(b|c.*).+", "a", "(?s:(?:b|c.*).+)");
    f("ab|ac", "a", "[bc]");
    f("(?i)xyz", "", "(?i:XYZ)");
    f("(?i)foo|bar", "", "(?i:FOO|BAR)");
    f("(?i)up.+x", "", "(?is:UP.+X)");
    f("(?smi)xy.*z$", "", "(?ims:XY.*Z$)");

    // test invalid regexps
    f("a(", "a(", "");
    f("a[", "a[", "");
    f("a[]", "a[]", "");
    f("a{", "a{", "");
    f("a{}", "a{}", "");
    f("invalid(regexp", "invalid(regexp", "");

    // The transformed regexp mustn't match aba
    f("a?(^ba|c)", "", "a?(?:\\Aba|c)");

    // The transformed regexp mustn't match barx
    f("(foo|bar$)x*", "", "(?-m:(?:foo|bar$)x*)");

    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5297
    f(".+;|;.+", "", "(?s:.+;|;.+)");
    f("^(.+);|;(.+)$", "", "(?s:.+;|;.+)");
    f("^(.+);$|^;(.+)$", "", "(?s:.+;|;.+)");
    f(".*;|;.*", "", "(?s:.*;|;.*)");
    f("^(.*);|;(.*)$", "", "(?s:.*;|;.*)");
    f("^(.*);$|^;(.*)$", "", "(?s:.*;|;.*)");
}

#[test]
fn remove_start_end_anchors() {
    let f = |s: &str, expected: &str| {
        assert_eq!(super::remove_start_end_anchors(s), expected, "s={s:?}");
    };

    f("", "");
    f("a", "a");
    f("^^abc", "abc");
    f("a^b$c", "a^b$c");
    f("$$abc^", "$$abc^");
    f("^abc|de$", "abc|de");
    f("abc\\$", "abc\\$");
    f("^abc\\$$$", "abc\\$");
    f("^a\\$b\\$$", "a\\$b\\$");
}
