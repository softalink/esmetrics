use esm_gotemplate::time::RFC3339;

use super::funcs::template_funcs;
use super::*;
use crate::datasource::Label;
use crate::testutil::{expect_error, lock_globals};

fn call(name: &str, args: &[Value]) -> esm_gotemplate::Result<Value> {
    template_funcs()[name].call(args)
}

fn call_string(name: &str, args: &[Value]) -> String {
    call(name, args).unwrap().as_str().unwrap().to_owned()
}

#[test]
fn template_funcs_string_conversion() {
    let f = |name: &str, s: &str, want: &str| assert_eq!(call_string(name, &[s.into()]), want, "{name}({s:?})");

    f("title", "foo bar", "Foo Bar");
    f("toUpper", "foo", "FOO");
    f("toLower", "FOO", "foo");
    f("pathEscape", "foo/bar\n+baz", "foo%2Fbar%0A+baz");
    f("queryEscape", "foo+bar\n+baz", "foo%2Bbar%0A%2Bbaz");
    f("jsonEscape", "foo{bar=\"baz\"}\n + 1", r#""foo{bar=\"baz\"}\n + 1""#);
    f("quotesEscape", "foo{bar=\"baz\"}\n + 1", r#"foo{bar=\"baz\"}\n + 1"#);
    f("htmlEscape", "foo < 10\nabc", "foo &lt; 10\nabc");
    f("crlfEscape", "foo\nbar\rx", r"foo\nbar\rx");
    f("stripPort", "foo", "foo");
    f("stripPort", "foo:1234", "foo");
    f("stripDomain", "foo.bar.baz", "foo");
    f("stripDomain", "foo.bar:123", "foo:123");
}

#[test]
fn template_funcs_match() {
    let is_match = |pattern: &str, s: &str| match call("match", &[pattern.into(), s.into()])? {
        Value::Bool(b) => Ok(b),
        v => Err(format!("{v:?}")),
    };
    assert!(is_match("invalid[regexp", "abc").is_err());
    assert_eq!(is_match("abc", "def"), Ok(false));
    assert_eq!(is_match("a.+b", "acsdb"), Ok(true));
}

#[test]
fn template_funcs_formatting() {
    let f = |name: &str, v: Value, want: &str| assert_eq!(call_string(name, std::slice::from_ref(&v)), want, "{v:?}");
    use Value::{Float, Int};

    f("humanize1024", Float(0.0), "0");
    f("humanize1024", Float(f64::INFINITY), "+Inf");
    f("humanize1024", Float(f64::NAN), "NaN");
    f("humanize1024", Float(127_087.0), "124.1ki");
    f("humanize1024", Float(130_137_088.0), "124.1Mi");
    f("humanize1024", Float(133_260_378_112.0), "124.1Gi");
    f("humanize1024", Float(136_458_627_186_688.0), "124.1Ti");
    f("humanize1024", Float(139_733_634_239_168_512.0), "124.1Pi");
    f("humanize1024", Float(143_087_241_460_908_556_288.0), "124.1Ei");
    f("humanize1024", Float(146_521_335_255_970_361_638_912.0), "124.1Zi");
    f("humanize1024", Float(150_037_847_302_113_650_318_245_888.0), "124.1Yi");
    f("humanize1024", Float(153_638_755_637_364_377_925_883_789_312.0), "1.271e+05Yi");

    f("humanize", Float(127_087.0), "127.1k");
    f("humanize", Float(136_458_627_186_688.0), "136.5T");

    f("humanizeDuration", Int(1), "1s");
    f("humanizeDuration", Float(0.2), "200ms");
    f("humanizeDuration", Int(42000), "11h 40m 0s");
    f("humanizeDuration", Int(16_790_555), "194d 8h 2m 35s");

    f("humanizePercentage", Int(1), "100%");
    f("humanizePercentage", Float(0.8), "80%");
    f("humanizePercentage", Float(0.015), "1.5%");

    f("humanizeTimestamp", Int(1_679_055_557), "2023-03-17 12:19:17 +0000 UTC");
}

#[test]
fn template_funcs_format_time() {
    let f = |layout: &str, v: Value, want: &str| assert_eq!(call_string("formatTime", &[layout.into(), v]), want);

    f(RFC3339, Value::Float(1_679_055_557.0), "2023-03-17T12:19:17Z");
    f("2006-01-02T15:04:05", Value::Int64(1_679_055_557), "2023-03-17T12:19:17");
    f("02 Jan 06 15:04 MST", Value::Int(1_679_055_557), "17 Mar 23 12:19 UTC");
}

/// Compares the outputs and the errors with those of Go, which `testdata/funcs.jsonl` holds.
#[test]
fn template_funcs_work_like_in_go() {
    let _lock = lock_globals();
    let original = MASTER_TEMPLATE.read().clone();
    load(&[], &Url::parse("https://vm.example/pre%2Ffix/x?y=1").unwrap()).unwrap();
    reload();
    let query = |q: &str| {
        let metric = |instance: &str, value: f64| {
            let labels = [("__name__", "up"), ("instance", instance), ("job", "vm")];
            let labels = labels.iter().map(|(k, v)| Label::new(*k, *v)).collect();
            Metric { labels, timestamps: vec![100], values: vec![value] }
        };
        match q {
            "up" => Ok(vec![metric("b", 1.0), metric("a", 2.5)]),
            "err" => Err(anyhow!("cannot query")),
            _ => Ok(Vec::new()),
        }
    };
    let base = get_with_funcs(funcs_with_query(Some(Arc::new(query))));
    *MASTER_TEMPLATE.write() = original;
    let base = base.unwrap();
    let mut failures = Vec::new();
    for line in std::fs::read_to_string("templates/testdata/funcs.jsonl").unwrap().lines() {
        let want: HashMap<String, String> = serde_json::from_str(line).unwrap();
        let mut t = base.clone();
        let result = t.parse(&want["template"]).and_then(|()| t.execute(Value::Nil));
        let want_result = want.get("out").ok_or_else(|| &want["err"]);
        if result.as_ref() != want_result {
            failures.push(format!("{}\n  got:  {result:?}\n  want: {want_result:?}", want["template"]));
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn templates_load_failure() {
    let _lock = lock_globals();
    let f = |patterns: &[&str], want: &str| {
        let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
        expect_error(load(&patterns, &Url::default()), want);
    };

    // load template with syntax error
    f(&["templates/other/nested/bad0-*.tpl", "templates/test/good0-*.tpl"], "failed to parse template glob");
}

#[test]
fn templates_load_success() {
    let _lock = lock_globals();
    let f = |patterns: &[&str], want: &str| {
        let original = MASTER_TEMPLATE.read().clone();
        let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
        load(&patterns, &Url::default()).unwrap();
        reload();
        let got = std::mem::replace(&mut *MASTER_TEMPLATE.write(), original);
        let mut current = new_template().unwrap();
        current.parse(want).unwrap();
        assert!(got.replacement.is_none());
        assert_eq!(got.current.unwrap().templates(), current.templates());
    };

    // non existing path
    f(&["templates/non-existing/good-*.tpl", "templates/absent/good-*.tpl"], "");

    // existing path
    f(
        &["templates/test/good0-*.tpl"],
        r#"
		{{- define "good0-test.tpl" -}}{{- end -}}
		{{- define "test.0" -}}
			{{ printf "Hello %s!" externalURL }}
		{{- end -}}
		{{- define "test.2" -}}
			{{ printf "Hello %s!" externalURL }}
		{{- end -}}
		{{- define "test.3" -}}
			{{ printf "Hello %s!" externalURL }}
		{{- end -}}
	"#,
    );

    // existing path defined template override
    f(
        &["templates/other/nested/good0-*.tpl"],
        r#"
		{{- define "good0-test.tpl" -}}{{- end -}}
		{{- define "test.0" -}}
			{{ printf "Hello %s!" externalURL }}
		{{- end -}}
		{{- define "test.1" -}}
			{{ printf "Hello %s!" externalURL }}
		{{- end -}}
		{{- define "test.3" -}}
			{{ printf "Hello %s!" externalURL }}
		{{- end -}}
	"#,
    );
}
