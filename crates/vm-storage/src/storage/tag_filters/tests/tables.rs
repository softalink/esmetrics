//! Tables extracted from `tag_filters_test.go` by a script.
use super::{CompositeCase, RegexpCase};

/// Filters, and the expected composite filters.
#[rustfmt::skip]
pub(super) const COMPOSITE: &[CompositeCase] = &[
    // Empty filters
    (&[], &[&[]]),
    // A single non-name filter
    (&[(b"foo", b"bar", false, false)], &[&[(b"foo", b"bar", false, false)]]),
    // Multiple non-name filters
    (&[(b"foo", b"bar", false, false), (b"x", b"yy", true, false)], &[&[(b"foo", b"bar", false, false), (b"x", b"yy", true, false)]]),
    // A single name filter
    (&[(b"", b"bar", false, false)], &[&[(b"", b"bar", false, false)]]),
    // Two name filters
    (&[(b"", b"bar", false, false), (b"", b"baz", false, false)], &[&[(b"", b"bar", false, false), (b"", b"baz", false, false)]]),
    // A name filter with non-name filter.
    (&[(b"", b"bar", false, false), (b"foo", b"abc", false, false)], &[&[(b"\xfe\x03barfoo", b"abc", false, false)]]),
    // A name filter with a single negative filter
    (&[(b"", b"bar", false, false), (b"foo", b"abc", true, false)], &[&[(b"", b"bar", false, false), (b"foo", b"abc", true, false)]]),
    // A name filter with a negative and a positive filter
    (&[(b"", b"bar", false, false), (b"foo", b"abc", true, false), (b"a", b"b.+", false, true)], &[&[(b"\xfe\x03barfoo", b"abc", true, false), (b"\xfe\x03bara", b"b.+", false, true)]]),
    // Two name filters with non-name filter.
    (&[(b"", b"bar", false, false), (b"", b"baz", false, false), (b"foo", b"abc", false, false)], &[&[(b"", b"bar", false, false), (b"\xfe\x03bazfoo", b"abc", false, false)]]),
    // A name filter with regexp non-name filter, which can be converted to non-regexp.
    (&[(b"", b"bar", false, false), (b"foo", b"abc", false, true)], &[&[(b"\xfe\x03barfoo", b"abc", false, false)]]),
    // A name filter with regexp non-name filter.
    (&[(b"", b"bar", false, false), (b"foo", b"abc.+", false, true)], &[&[(b"\xfe\x03barfoo", b"abc.+", false, true)]]),
    // A name filter with graphite filter.
    (&[(b"", b"bar", false, false), (b"__graphite__", b"foo.*.bar", false, false)], &[&[(b"", b"bar", false, false), (b"__graphite__", b"foo.*.bar", false, false)]]),
    // A name filter with non-name filter and a graphite filter.
    (&[(b"", b"bar", false, false), (b"foo", b"abc", false, true), (b"__graphite__", b"foo.*.bar", false, false)], &[&[(b"\xfe\x03barfoo", b"abc", false, false), (b"__graphite__", b"foo.*.bar", false, false)]]),
    // Regexp name filter, which can be converted to non-regexp, with non-name filter.
    (&[(b"", b"bar", false, true), (b"foo", b"abc", false, false)], &[&[(b"\xfe\x03barfoo", b"abc", false, false)]]),
    // Multiple values regexp filter, which can be converted to non-regexp.
    (&[(b"", b"bar|foo", false, true)], &[&[(b"", b"bar|foo", false, true)]]),
    // Multiple values regexp filter with common prefix, which can be converted to non-regexp.
    (&[(b"", b"xxx(bar|foo)", false, true)], &[&[(b"", b"xxx(bar|foo)", false, true)]]),
    // Multiple values regexp filter, which can be converted to non-regexp, with non-name filter.
    (&[(b"", b"bar|foo", false, true), (b"foo", b"abc", false, false)], &[&[(b"\xfe\x03barfoo", b"abc", false, false)], &[(b"\xfe\x03foofoo", b"abc", false, false)]]),
    // Multiple values regexp filter with common prefix, which can be converted to non-regexp, with non-name filter.
    (&[(b"", b"xxx(bar|foox)", false, true), (b"foo", b"abc", false, false)], &[&[(b"\xfe\x06xxxbarfoo", b"abc", false, false)], &[(b"\xfe\x07xxxfooxfoo", b"abc", false, false)]]),
    // Two multiple values regexp filter, which can be converted to non-regexp, with non-name filter.
    (&[(b"", b"bar|foo", false, true), (b"", b"abc|def", false, true), (b"face", b"air", false, false)], &[&[(b"", b"bar|foo", false, true), (b"\xfe\x03abcface", b"air", false, false)], &[(b"", b"bar|foo", false, true), (b"\xfe\x03defface", b"air", false, false)]]),
    // Multiple values regexp filter with a single negative filter
    (&[(b"", b"bar|foo", false, true), (b"foo", b"abc", true, false)], &[&[(b"", b"bar|foo", false, true), (b"foo", b"abc", true, false)]]),
    // Regexp name filter with non-name filter.
    (&[(b"", b"bar.+", false, true), (b"foo", b"abc", true, false)], &[&[(b"", b"bar.+", false, true), (b"foo", b"abc", true, false)]]),
    // Regexp non-name filter, which matches anything.
    (&[(b"", b"bar", false, false), (b"foo", b".*", false, true)], &[&[(b"", b"bar", false, false)]]),
];

/// Regexp, or values, matches, mismatches, literal suffix.
#[rustfmt::skip]
pub(super) const REGEXPS: &[RegexpCase] = &[
    ("", &[""], &[""], &["foo", "x"], ""),
    ("foo", &["foo"], &["foo"], &["", "bar"], ""),
    ("(?s)(foo)?", &[], &["foo", ""], &["s", "bar"], ""),
    ("foo.*", &[], &["foo", "foobar"], &["xfoo", "xfoobar", "", "a"], ""),
    ("foo(a|b)?", &[], &["fooa", "foob", "foo"], &["xfoo", "xfoobar", "", "fooc", "fooba"], ""),
    (".*foo", &[], &["foo", "xfoo"], &["foox", "xfoobar", "", "a"], "foo"),
    ("(a|b)?foo", &[], &["foo", "afoo", "bfoo"], &["foox", "xfoobar", "", "a"], "foo"),
    (".*foo.*", &[], &["foo", "xfoo", "foox", "xfoobar"], &["", "bar", "foxx"], ""),
    (".*foo.+", &[], &["foo1", "xfoodff", "foox", "xfoobar"], &["", "bar", "foo", "fox"], ""),
    (".+foo.+", &[], &["xfoo1", "xfoodff", "xfoox", "xfoobar"], &["", "bar", "foo", "foox", "xfoo"], ""),
    (".+foo.*", &[], &["xfoo", "xfoox", "xfoobar"], &["", "bar", "foo", "fox"], ""),
    (".+foo(a|b)?", &[], &["xfoo", "xfooa", "xafoob"], &["", "bar", "foo", "foob"], ""),
    (".*foo(a|b)?", &[], &["foo", "foob", "xafoo", "xfooa"], &["", "bar", "fooba"], ""),
    ("(a|b)?foo(a|b)?", &[], &["foo", "foob", "afoo", "afooa"], &["", "bar", "fooba", "xfoo"], ""),
    ("((.*)foo(.*))", &[], &["foo", "xfoo", "foox", "xfoobar"], &["", "bar", "foxx"], ""),
    (".+foo", &[], &["afoo", "bbfoo"], &["foo", "foobar", "afoox", ""], "foo"),
    ("a|b", &["a", "b"], &["a", "b"], &["xa", "bx", "xab", ""], ""),
    ("(a|b)", &["a", "b"], &["a", "b"], &["xa", "bx", "xab", ""], ""),
    ("(a|b)foo(c|d)", &["afooc", "afood", "bfooc", "bfood"], &["afooc", "bfood"], &["foo", "", "afoo", "fooc", "xfood"], ""),
    ("foo.+", &[], &["foox", "foobar"], &["foo", "afoox", "afoo", ""], ""),
    (".*foo.*bar", &[], &["foobar", "xfoobar", "xfooxbar", "fooxbar"], &["", "foobarx", "afoobarx", "aaa"], "bar"),
    ("foo.*bar", &[], &["foobar", "fooxbar"], &["xfoobar", "", "foobarx", "aaa"], "bar"),
    ("foo.*bar.*", &[], &["foobar", "fooxbar", "foobarx", "fooxbarx"], &["", "afoobarx", "aaa", "afoobar"], ""),
    ("foo.*bar.*baz", &[], &["foobarbaz", "fooxbarxbaz", "foobarxbaz", "fooxbarbaz"], &["", "afoobarx", "aaa", "afoobar", "foobarzaz"], "baz"),
    (".+foo.+(b|c).+", &[], &["xfooxbar", "xfooxca"], &["", "foo", "foob", "xfooc", "xfoodc"], ""),
    ("(?i)foo", &[], &["foo", "Foo", "FOO"], &["xfoo", "foobar", "xFOObar"], ""),
    ("(?i).+foo", &[], &["xfoo", "aaFoo", "bArFOO"], &["foosdf", "xFOObar"], ""),
    ("(?i)(foo|bar)", &[], &["foo", "Foo", "BAR", "bAR"], &["foobar", "xfoo", "xFOObAR"], ""),
    ("(?i)foo.*bar", &[], &["foobar", "FooBAR", "FOOxxbaR"], &["xfoobar", "foobarx", "xFOObarx"], ""),
    (".*", &[], &["", "a", "foo", "foobar"], &[], ""),
    (r".+|", &[], &["", "a", "foo", "foobar"], &[], ""),
    (r".+||foo|bar", &[], &["", "a", "foo", "foobar"], &[], ""),
    ("foo|.*", &[], &["", "a", "foo", "foobar"], &[], ""),
    (".+", &[], &["a", "foo"], &[""], ""),
    ("(.+)*(foo)?", &[], &["a", "foo", ""], &[], ""),
    // Graphite-like regexps
    (r"foo\.[^.]*\.bar\.ba(xx|zz)[^.]*\.a", &[], &["foo.ss.bar.baxx.a", "foo.s.bar.bazzasd.a"], &["", "foo", "foo.ss.xar.baxx.a"], ".a"),
    (r"foo\.[^.]*?\.bar\.baz\.aaa", &[], &["foo.aa.bar.baz.aaa"], &["", "foo"], ".bar.baz.aaa"),
];

/// Regexp, prefix, suffix.
#[rustfmt::skip]
pub(super) const SIMPLIFY: &[(&str, &str, &str)] = &[
    ("", "", ""),
    ("^", "", ""),
    ("$", "", ""),
    ("^()$", "", ""),
    ("^(?:)$", "", ""),
    ("foobar", "foobar", ""),
    ("foo$|^foobar", "foo", "|bar"),
    ("^(foo$|^foobar)$", "foo", "|bar"),
    ("foobar|foobaz", "fooba", "[rz]"),
    ("(fo|(zar|bazz)|x)", "", "fo|zar|bazz|x"),
    ("(тестЧЧ|тест)", "тест", "ЧЧ|"),
    ("foo(bar|baz|bana)", "fooba", "[rz]|na"),
    ("^foobar|foobaz", "fooba", "[rz]"),
    ("^foobar|^foobaz$", "fooba", "[rz]"),
    ("foobar|foobaz", "fooba", "[rz]"),
    ("(?:^foobar|^foobaz)aa[^q]*", "fooba", "[rz]aa[^q]*"),
    ("foo[car]+", "foo", "[acr]+"),
    ("foo[a-z]+", "foo", "[a-z]+"),
    ("foo[car]*", "foo", "[acr]*"),
    ("foo[a-z]*", "foo", "[a-z]*"),
    ("foo[x]+", "foo", "x+"),
    ("foo[^x]+", "foo", "[^x]+"),
    ("foo[x]*", "foo", "x*"),
    ("foo[^x]*", "foo", "[^x]*"),
    ("foo[x]*bar", "foo", "x*bar"),
    ("fo\\Bo[x]*bar?", "", "fo\\Box*bar?"),
    ("foo[^s]+bar", "foo", "[^s]+bar"),
    ("a(b|c[dz]*)[eqw]+", "a", "(?:b|c[dz]*)[eqw]+"),
    ("ab|ad", "a", "[bd]"),
    ("(?i)xyz", "", "(?i:XYZ)"),
    ("(?i)foo|bar", "", "(?i:FOO|BAR)"),
    ("(?i)up.+x", "", "(?is:UP.+X)"),
    ("(?smi)xy.*z$", "", "(?ims:XY.*Z$)"),
    // test invalid regexps
    ("a(", "a(", ""),
    ("a[", "a[", ""),
    ("a[]", "a[]", ""),
    ("a{", "a{", ""),
    ("a{}", "a{}", ""),
    ("invalid(regexp", "invalid(regexp", ""),
    // The transformed regexp mustn't match aba
    ("a?(^ba|c)", "", "a?(?:\\Aba|c)"),
    // The transformed regexp mustn't match barx
    ("(foo|bar$)x*", "", "(?-m:(?:foo|bar$)x*)"),
];
