#[test]
fn escape_dots() {
    let f = |s: &str, expected: &str| {
        assert_eq!(super::escape_dots(s.as_bytes()), expected.as_bytes(), "escape_dots({s:?})");
    };
    f("", "");
    f("a", "a");
    f("foobar", "foobar");
    f(".", r#"\."#);
    f(".*", r#".*"#);
    f(".+", r#".+"#);
    f("..", r#"\.\."#);
    f("foo.b.{2}ar..+baz.*", r#"foo\.b.{2}ar\..+baz.*"#);
}

#[test]
fn escape_dots_in_regexp_label_filters() {
    let f = |s: &str, expected: &str| {
        let mut e = metricsql::parse(s).unwrap_or_else(|err| panic!("unexpected error in parse({s:?}): {err}"));
        super::escape_dots_in_regexp_label_filters(&mut e);
        assert_eq!(e.to_string(), expected, "s={s}");
    };
    f("2", "2");
    f(r#"foo.bar + 123"#, r#"foo.bar + 123"#);
    f(r#"foo{bar=~"baz.xx.yyy"}"#, r#"foo{bar=~"baz\\.xx\\.yyy"}"#);
    f(
        r#"sum(a.b{c="d.e",x=~"a.b.+[.a]",y!~"aaa.bb|cc.dd"}) + avg_over_time(1,sum({x=~"aa.bb"}))"#,
        r#"sum(a.b{c="d.e",x=~"a\\.b.+[\\.a]",y!~"aaa\\.bb|cc\\.dd"}) + avg_over_time(1, sum({x=~"aa\\.bb"}))"#,
    );
}
