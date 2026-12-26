//! Extracted from `tag_filters_test.go` by a script.
use super::SuffixTester;

#[test]
fn tag_filter_match_suffix() {
    // plain-value
    let t = SuffixTester::new("xx", false, false, "xx");
    // Plain value must match empty suffix only
    t.must_match("");
    t.must_mismatch("foo");
    t.must_mismatch("xx");
    // negative-plain-value
    let t = SuffixTester::new("xx", true, false, "xx");
    // Negaitve plain value must match all except empty suffix
    t.must_mismatch("");
    t.must_match("foo");
    t.must_match("foxx");
    t.must_match("xx");
    t.must_match("xxx");
    t.must_match("xxfoo");
    // regexp-convert-to-plain-value
    let t = SuffixTester::new("http", false, true, "http");
    // Must match only empty suffix
    t.must_match("");
    t.must_mismatch("x");
    t.must_mismatch("http");
    t.must_mismatch("foobar");
    // negative-regexp-convert-to-plain-value
    let t = SuffixTester::new("http", true, true, "http");
    // Must match all except empty suffix
    t.must_mismatch("");
    t.must_match("x");
    t.must_match("xhttp");
    t.must_match("http");
    t.must_match("httpx");
    t.must_match("foobar");
    // regexp-prefix-any-suffix
    let t = SuffixTester::new("http.*", false, true, "http");
    // Must match any suffix
    t.must_match("");
    t.must_match("x");
    t.must_match("http");
    t.must_match("foobar");
    // negative-regexp-prefix-any-suffix
    let t = SuffixTester::new("http.*", true, true, "http");
    // Mustn't match any suffix
    t.must_mismatch("");
    t.must_mismatch("x");
    t.must_mismatch("xhttp");
    t.must_mismatch("http");
    t.must_mismatch("httpsdf");
    t.must_mismatch("foobar");
    // regexp-prefix-contains-suffix
    let t = SuffixTester::new("http.*foo.*", false, true, "http");
    // Must match any suffix with `foo`
    t.must_mismatch("");
    t.must_mismatch("x");
    t.must_mismatch("http");
    t.must_match("foo");
    t.must_match("foobar");
    t.must_match("xfoobar");
    t.must_match("xfoo");
    // negative-regexp-prefix-contains-suffix
    let t = SuffixTester::new("http.*foo.*", true, true, "http");
    // Must match any suffix without `foo`
    t.must_match("");
    t.must_match("x");
    t.must_match("http");
    t.must_mismatch("foo");
    t.must_mismatch("foobar");
    t.must_mismatch("xfoobar");
    t.must_mismatch("xfoo");
    t.must_mismatch("httpfoo");
    t.must_mismatch("httpfoobar");
    t.must_mismatch("httpxfoobar");
    t.must_mismatch("httpxfoo");
    // negative-regexp-noprefix-contains-suffix
    let t = SuffixTester::new(".*foo.*", true, true, "");
    // Must match anything not matching `.*foo.*`
    t.must_match("");
    t.must_match("x");
    t.must_match("http");
    t.must_mismatch("foo");
    t.must_mismatch("foobar");
    t.must_mismatch("xfoobar");
    t.must_mismatch("xfoo");
    // regexp-prefix-special-suffix
    let t = SuffixTester::new("http.*bar", false, true, "http");
    // Must match suffix ending on bar
    t.must_mismatch("");
    t.must_mismatch("x");
    t.must_match("bar");
    t.must_mismatch("barx");
    t.must_match("foobar");
    t.must_mismatch("foobarx");
    // negative-regexp-prefix-special-suffix
    let t = SuffixTester::new("http.*bar", true, true, "http");
    // Mustn't match suffix ending on bar
    t.must_match("");
    t.must_mismatch("bar");
    t.must_mismatch("xhttpbar");
    t.must_mismatch("httpbar");
    t.must_match("httpbarx");
    t.must_mismatch("httpxybar");
    t.must_match("httpxybarx");
    t.must_mismatch("ahttpxybar");
    // negative-regexp-noprefix-special-suffix
    let t = SuffixTester::new(".*bar", true, true, "");
    // Must match all except the regexp from value
    t.must_match("");
    t.must_mismatch("bar");
    t.must_mismatch("xhttpbar");
    t.must_match("barx");
    t.must_match("pbarx");
    // regexp-prefix-word-boundary-suffix
    let t = SuffixTester::new("http\\b.*", false, true, "");
    // \b depends on the char before it, so it must be matched together with the http prefix
    t.must_match("http");
    t.must_match("http.requests");
    t.must_mismatch("https");
    t.must_mismatch("httpx.requests");
    // regexp-or-suffixes
    let t = SuffixTester::new("http(foo|bar)", false, true, "http");
    assert_eq!(t.tf.or_suffixes, [b"bar", b"foo"]);
    // Must match foo or bar suffix
    t.must_mismatch("");
    t.must_mismatch("x");
    t.must_match("bar");
    t.must_mismatch("barx");
    t.must_match("foo");
    t.must_mismatch("foobar");
    // negative-regexp-or-suffixes
    let t = SuffixTester::new("http(foo|bar)", true, true, "http");
    assert_eq!(t.tf.or_suffixes, [b"bar", b"foo"]);
    // Mustn't match foo or bar suffix
    t.must_match("");
    t.must_match("x");
    t.must_mismatch("foo");
    t.must_match("fooa");
    t.must_match("xfooa");
    t.must_mismatch("bar");
    t.must_match("xhttpbar");
    // regexp-iflag-no-suffix
    let t = SuffixTester::new("(?i)http", false, true, "");
    // Must match case-insensitive http
    t.must_match("http");
    t.must_match("HTTP");
    t.must_match("hTTp");
    t.must_mismatch("");
    t.must_mismatch("foobar");
    t.must_mismatch("xhttp");
    t.must_mismatch("xhttp://");
    t.must_mismatch("hTTp://foobar.com");
    // negative-regexp-iflag-no-suffix
    let t = SuffixTester::new("(?i)http", true, true, "");
    // Mustn't match case-insensitive http
    t.must_mismatch("http");
    t.must_mismatch("HTTP");
    t.must_mismatch("hTTp");
    t.must_match("");
    t.must_match("foobar");
    t.must_match("xhttp");
    t.must_match("xhttp://");
    t.must_match("hTTp://foobar.com");
    // regexp-iflag-any-suffix
    let t = SuffixTester::new("(?i)http.*", false, true, "");
    // Must match case-insensitive http
    t.must_match("http");
    t.must_match("HTTP");
    t.must_match("hTTp://foobar.com");
    t.must_mismatch("");
    t.must_mismatch("foobar");
    t.must_mismatch("xhttp");
    t.must_mismatch("xhttp://");
    // negative-regexp-iflag-any-suffix
    let t = SuffixTester::new("(?i)http.*", true, true, "");
    // Mustn't match case-insensitive http
    t.must_mismatch("http");
    t.must_mismatch("HTTP");
    t.must_mismatch("hTTp://foobar.com");
    t.must_match("");
    t.must_match("foobar");
    t.must_match("xhttp");
    t.must_match("xhttp://");
    // non-empty-string-regexp-negative-match
    let t = SuffixTester::new(".+", true, true, "");
    assert!(t.tf.or_suffixes.is_empty(), "unexpected or suffixes: {:?}", t.tf.or_suffixes);
    t.must_match("");
    t.must_mismatch("x");
    t.must_mismatch("foo");
    // non-empty-string-regexp-match
    let t = SuffixTester::new(".+", false, true, "");
    assert!(t.tf.or_suffixes.is_empty(), "unexpected or suffixes: {:?}", t.tf.or_suffixes);
    t.must_mismatch("");
    t.must_match("x");
    t.must_match("foo");
    // match-all-regexp-negative-match
    let t = SuffixTester::new(".*", true, true, "");
    assert!(t.tf.or_suffixes.is_empty(), "unexpected or suffixes: {:?}", t.tf.or_suffixes);
    t.must_mismatch("");
    t.must_mismatch("x");
    t.must_mismatch("foo");
    // match-all-regexp-match
    let t = SuffixTester::new(".*", false, true, "");
    assert!(t.tf.or_suffixes.is_empty(), "unexpected or suffixes: {:?}", t.tf.or_suffixes);
    t.must_match("");
    t.must_match("x");
    t.must_match("foo");
}
