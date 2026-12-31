#[test]
fn replace_alternate_regexps_with_graphite_wildcards() {
    let f = |q: &str, want: &str| {
        let got = super::replace_alternate_regexps_with_graphite_wildcards(q.as_bytes());
        assert_eq!(String::from_utf8(got).unwrap(), want, "{q}");
    };
    f("", "");
    f("foo", "foo");
    f("foo(bar", "foo(bar");
    f("foo.(bar|baz", "foo.(bar|baz");
    f("foo.(bar).x", "foo.{bar}.x");
    f("foo.(bar|baz).*.{x,y}", "foo.{bar,baz}.*.{x,y}");
    f("foo.(bar|baz).*.{x,y}(z|aa)", "foo.{bar,baz}.*.{x,y}{z,aa}");
    f("foo(.*)", "foo*");
}
