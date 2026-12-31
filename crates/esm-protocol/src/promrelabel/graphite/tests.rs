// Generated from lib/promrelabel/graphite_test.go.
use super::*;

#[test]
fn graphite_template_match_expand() {
    let f = |match_tpl: &str, s: &str, replace_tpl: &str, want: &str| {
        let mut matches = Vec::new();
        if !MatchTemplate::new(match_tpl).matches(&mut matches, s.as_bytes()) {
            matches.clear();
        }
        let mut result = Vec::new();
        ReplaceTemplate::new(replace_tpl).expand(&mut result, &matches);
        assert_eq!(result, want.as_bytes(), "{match_tpl} {s} {replace_tpl}");
    };
    f("", "", "", "");
    f("test.*.*.counter", "test.foo.bar.counter", "${2}_total", "bar_total");
    f("test.*.*.counter", "test.foo.bar.counter", "$1_total", "foo_total");
    f("test.*.*.counter", "test.foo.bar.counter", "total_$0", "total_test.foo.bar.counter");
    f("test.dispatcher.*.*.*", "test.dispatcher.foo.bar.baz", "$3-$2-$1", "baz-bar-foo");
    f("*.signup.*.*", "foo.signup.bar.baz", "$1-${3}_$2_total", "foo-baz_bar_total");
}

#[test]
fn graphite_match_template_match() {
    let f = |tpl: &str, s: &str, want: &[&str], ok_expected: bool| {
        let mut matches = Vec::new();
        let ok = MatchTemplate::new(tpl).matches(&mut matches, s.as_bytes());
        assert_eq!(ok, ok_expected, "tpl={tpl:?}, s={s:?}");
        if ok {
            let want: Vec<&[u8]> = want.iter().map(|w| w.as_bytes()).collect();
            assert_eq!(matches, want, "tpl={tpl:?}, s={s:?}");
        }
    };
    f("", "", &[""], true);
    f("", "foobar", &[], false);
    f("foo", "foo", &["foo"], true);
    f("foo", "", &[], false);
    f("foo.bar.baz", "foo.bar.baz", &["foo.bar.baz"], true);
    f("*", "foobar", &["foobar", "foobar"], true);
    f("**", "foobar", &[], false);
    f("*", "foo.bar", &[], false);
    f("*foo", "barfoo", &["barfoo", "bar"], true);
    f("*foo", "foo", &["foo", ""], true);
    f("*foo", "bar.foo", &[], false);
    f("foo*", "foobar", &["foobar", "bar"], true);
    f("foo*", "foo", &["foo", ""], true);
    f("foo*", "foo.bar", &[], false);
    f("foo.*", "foobar", &[], false);
    f("foo.*", "foo.bar", &["foo.bar", "bar"], true);
    f("foo.*", "foo.bar.baz", &[], false);
    f("*.*.baz", "foo.bar.baz", &["foo.bar.baz", "foo", "bar"], true);
    f("*.bar", "foo.bar.baz", &[], false);
    f("*.bar", "foo.baz", &[], false);
}

#[test]
fn graphite_replace_template_expand() {
    let f = |tpl: &str, matches: &[&str], want: &str| {
        let matches: Vec<&[u8]> = matches.iter().map(|m| m.as_bytes()).collect();
        let mut result = Vec::new();
        ReplaceTemplate::new(tpl).expand(&mut result, &matches);
        assert_eq!(result, want.as_bytes(), "{tpl}");
    };
    f("", &[], "");
    f("foo", &[], "foo");
    f("$", &[], "$");
    f("$1", &[], "$1");
    f("${123", &[], "${123");
    f("${123}", &[], "${123}");
    f("${foo}45$sdf$3", &[], "${foo}45$sdf$3");
    f("$1", &["foo", "bar"], "bar");
    f("$0-$1", &["foo", "bar"], "foo-bar");
    f("x-${0}-$1", &["foo", "bar"], "x-foo-bar");
}
