//! Generated from `searchutil_test.go`.
use super::*;

/// The args of a request with a post form and URL values, both in query string syntax.
struct Request {
    form: Vec<(String, String)>,
    url: Vec<(String, String)>,
}

/// `url.ParseQuery` for strings without escapes.
fn parse_query(qs: &str) -> Vec<(String, String)> {
    qs.split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (k.to_owned(), v.to_owned())
        })
        .collect()
}

impl RequestArgs for Request {
    fn url_values(&self, key: &str) -> Option<Vec<&str>> {
        let v: Vec<&str> = self.url.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect();
        (!v.is_empty()).then_some(v)
    }

    fn form_values(&self, key: &str) -> Vec<&str> {
        self.form.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str()).collect()
    }
}

fn request_with_form(qs: &str) -> Request {
    Request { form: parse_query(qs), url: parse_query(qs) }
}

fn tag_filters_to_string(tfs: &[TagFilter]) -> String {
    let filters: Vec<String> = tfs
        .iter()
        .map(|tf| {
            let op = match (tf.is_negative, tf.is_regexp) {
                (true, true) => "!~",
                (true, false) => "!=",
                (false, true) => "=~",
                (false, false) => "=",
            };
            let value = gofmt::quote(&String::from_utf8_lossy(&tf.value));
            format!("{}{op}{value}", String::from_utf8_lossy(&tf.key))
        })
        .collect();
    format!("{{{}}}", filters.join(","))
}

fn tag_filterss_to_strings(tfss: &[Vec<TagFilter>]) -> Vec<String> {
    tfss.iter().map(|tfs| tag_filters_to_string(tfs)).collect()
}

fn selector(s: &str) -> Vec<Vec<TagFilter>> {
    parse_metric_selector(s).unwrap_or_else(|err| panic!("cannot parse {s:?}: {err}"))
}

#[test]
fn get_extra_tag_filters() {
    let f = |r: &Request, want: &[&str], want_err: bool| {
        let result = super::get_extra_tag_filters(r);
        assert_eq!(result.is_err(), want_err, "unexpected error: {:?}", result.as_ref().err());
        assert_eq!(tag_filterss_to_strings(&result.unwrap_or_default()), want);
    };
    f(&request_with_form("extra_label=label=value"), &[r#"{label="value"}"#], false);
    f(&request_with_form("extra_label=job=vmagent&extra_label=dc=gce"), &[r#"{job="vmagent",dc="gce"}"#], false);
    f(&request_with_form(r#"extra_filters={foo="bar"}"#), &[r#"{foo="bar"}"#], false);
    f(
        &request_with_form(r#"extra_filters={foo="bar"}&extra_filters[]={baz!~"aa",x=~"y"}"#),
        &[r#"{foo="bar",baz!~"aa",x=~"y"}"#],
        false,
    );
    f(
        &request_with_form(r#"extra_filters[]={foo="bar"}&extra_filters[]={baz="aa"}"#),
        &[r#"{foo="bar",baz="aa"}"#],
        false,
    );
    f(&request_with_form(r#"extra_filters={foo="bar"}&extra_filters={baz="aa"}"#), &[r#"{foo="bar",baz="aa"}"#], false);
    f(
        &request_with_form(r#"extra_filters[]={vm_account_id="7"}&extra_filters[]={vm_account_id="42"}"#),
        &[r#"{vm_account_id="7",vm_account_id="42"}"#],
        false,
    );
    f(
        &request_with_form(r#"extra_label=job=vmagent&extra_label=dc=gce&extra_filters={foo="bar"}"#),
        &[r#"{job="vmagent",dc="gce",foo="bar"}"#],
        false,
    );
    f(
        &request_with_form(
            r#"extra_label=job=vmagent&extra_label=dc=gce&extra_filters[]={foo="bar"}&extra_filters[]={x=~"y|z",a="b"}"#,
        ),
        &[r#"{job="vmagent",dc="gce",foo="bar",x=~"y|z",a="b"}"#],
        false,
    );
    f(
        &request_with_form(r#"extra_filters[]={vm_account_id="7",vm_project_id="9" or vm_account_id="42"}"#),
        &[r#"{vm_account_id="7",vm_project_id="9"}"#, r#"{vm_account_id="42"}"#],
        false,
    );
    f(
        &request_with_form(
            r#"extra_label=job=vmagent&extra_filters[]={env="prod" or env="dev"}&extra_filters={team!="devops"}"#,
        ),
        &[r#"{job="vmagent",team!="devops",env="prod"}"#, r#"{job="vmagent",team!="devops",env="dev"}"#],
        false,
    );
    f(
        &request_with_form(r#"extra_filters={a="1" or a="2"}&extra_filters[]={b="1" or b="2"}"#),
        &[r#"{a="1",b="1"}"#, r#"{a="1",b="2"}"#, r#"{a="2",b="1"}"#, r#"{a="2",b="2"}"#],
        false,
    );
    f(
        &request_with_form(r#"extra_filters={env="prod" or env="dev"}&extra_filters={env="prod" or env="test"}"#),
        &[r#"{env="prod",env="prod"}"#],
        false,
    );
    f(
        &request_with_form(r#"extra_label=vm_account_id=1&extra_filters={vm_account_id="1" or vm_account_id="2"}"#),
        &[r#"{vm_account_id="1",vm_account_id="1"}"#],
        false,
    );
    f(&request_with_form("extra_label=bad_filter"), &[], true);
    f(&request_with_form(r#"extra_filters={bad_filter}"#), &[], true);
    f(&request_with_form(r#"extra_filters[]={bad_filter}"#), &[], true);
    f(&request_with_form(""), &[], false);
    f(
        &Request {
            form: parse_query(
                r#"extra_label=env=prod&extra_label=job=vmsingle&extra_label=tenant=prod&extra_filters[]={foo="bar"}&extra_filters[]={tenant="prod"}"#,
            ),
            url: parse_query(r#"extra_label=job=vmagent&extra_label=env=dev&extra_filters[]={tenant="dev"}"#),
        },
        &[r#"{job="vmagent",env="dev",tenant="dev"}"#],
        false,
    );
    f(&request_with_form("extra_label=&extra_filters=&extra_filters[]="), &[], false);
    f(
        &request_with_form(r#"extra_label=&extra_label=job=vmagent&extra_filters=&extra_filters[]={foo="bar"}"#),
        &[r#"{job="vmagent",foo="bar"}"#],
        false,
    );
    f(&request_with_form("extra_label=job=vmagent&extra_filters=&extra_filters[]="), &[r#"{job="vmagent"}"#], false);
    f(
        &Request {
            form: parse_query(
                r#"extra_label=env=prod&extra_label=job=vmsingle&extra_label=tenant=prod&extra_filters[]={foo="bar"}&extra_filters[]={tenant="prod"}"#,
            ),
            url: parse_query("extra_label=&extra_filters=&extra_filters[]="),
        },
        &[],
        false,
    );
}

#[test]
fn remove_impossible_tag_filterss() {
    let f = |s: &str, want: &[&str]| {
        assert_eq!(tag_filterss_to_strings(&super::remove_impossible_tag_filterss(selector(s))), want, "{s}");
    };
    f(r#"{a="1"}"#, &[r#"{a="1"}"#]);
    f(r#"{a="1",b="2"}"#, &[r#"{a="1",b="2"}"#]);
    f(r#"{a="1",a!="2"}"#, &[r#"{a="1",a!="2"}"#]);
    f(r#"{a!="1",a!="2"}"#, &[r#"{a!="1",a!="2"}"#]);
    f(r#"{a="1",a=~"2"}"#, &[r#"{a="1",a=~"2"}"#]);
    f(r#"{a="1",a!~"1"}"#, &[r#"{a="1",a!~"1"}"#]);
    f(r#"{a="1",a="2" or b="1"}"#, &[r#"{b="1"}"#]);
    f(r#"{a="1",a!="1" or b="1"}"#, &[r#"{b="1"}"#]);
    f(r#"{a!="1",a="1" or b="1"}"#, &[r#"{b="1"}"#]);
    f(r#"{a="1",b="1",a="2" or a="1",b="2"}"#, &[r#"{a="1",b="2"}"#]);
    f(r#"{a="1",a="2" or b="1",b!="1"}"#, &[r#"{a="1",a="2"}"#]);
}

#[test]
fn parse_metric_selector_success() {
    let f = |s: &str| {
        let tfs = parse_metric_selector(s).unwrap_or_else(|err| panic!("unexpected error when parsing {s:?}: {err}"));
        assert!(!tfs.is_empty(), "expecting non-nil tfs when parsing {s:?}");
    };
    f("foo");
    f(":foo");
    f("  :fo:bar.baz");
    f(r#"a{}"#);
    f(r#"{foo="bar"}"#);
    f(r#"{:f:oo=~"bar.+"}"#);
    f(r#"foo {bar != "baz"}"#);
    f(r#" { bar !~ "^ddd(x+)$", a="ss", __name__="sffd"}  "#);
    f(r#" { bar !~ "^ddd(x+)$", a="ss", "foo"}  "#);
    f(r#"(foo)"#);
    f(r#"\п\р\и\в\е\т{\ы="111"}"#);
}

#[test]
fn parse_metric_selector_error() {
    let f = |s: &str| assert!(parse_metric_selector(s).is_err(), "expecting non-nil error when parsing {s:?}");
    f("");
    f(r#"{}"#);
    f(r#"foo bar"#);
    f(r#"foo+bar"#);
    f(r#"sum(bar)"#);
    f(r#"x{y}"#);
    f(r#"x{y+z}"#);
    f(r#"foo[5m]"#);
    f(r#"foo offset 5m"#);
}

#[test]
fn join_tag_filterss() {
    let f = |src: Vec<Vec<TagFilter>>, etfs: Vec<Vec<TagFilter>>, want: &[&str]| {
        assert_eq!(tag_filterss_to_strings(&super::join_tag_filterss(src, etfs)), want);
    };
    f(
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#)].concat(),
        vec![],
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#],
    );
    f(
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#), selector(r#"{k5=~"v5"}"#)].concat(),
        vec![],
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#, r#"{k5=~"v5"}"#],
    );
    f(
        vec![],
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#)].concat(),
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#],
    );
    f(
        vec![],
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#), selector(r#"{k5=~"v5"}"#)].concat(),
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#, r#"{k5=~"v5"}"#],
    );
    f(
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#)].concat(),
        [selector(r#"{k5=~"v5"}"#)].concat(),
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4",k5=~"v5"}"#],
    );
    f(
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#), selector(r#"{k5=~"v5"}"#)].concat(),
        [selector(r#"{k6=~"v6"}"#)].concat(),
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4",k6=~"v6"}"#, r#"{k5=~"v5",k6=~"v6"}"#],
    );
    f(
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#)].concat(),
        [selector(r#"{k5=~"v5"}"#), selector(r#"{k6=~"v6"}"#)].concat(),
        &[r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4",k5=~"v5"}"#, r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4",k6=~"v6"}"#],
    );
    f(
        [selector(r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4"}"#), selector(r#"{k5=~"v5"}"#)].concat(),
        [selector(r#"{k6=~"v6"}"#), selector(r#"{k7=~"v7"}"#)].concat(),
        &[
            r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4",k6=~"v6"}"#,
            r#"{k1="v1",k2=~"v2",k3!="v3",k4!~"v4",k7=~"v7"}"#,
            r#"{k5=~"v5",k6=~"v6"}"#,
            r#"{k5=~"v5",k7=~"v7"}"#,
        ],
    );
}

#[test]
fn get_context_deadline() {
    let check = |d: Deadline, start: i64, timeout: Duration| {
        assert_eq!(d.deadline_timestamp(), Deadline::new(start, timeout, "").deadline_timestamp());
    };
    let start = clock::now_nanos();
    let r = request_with_form("");
    check(get_deadline_for_export(&r, start), start, *MAX_EXPORT_DURATION.get());
    check(get_deadline_for_labels_api(&r, start), start, *MAX_LABELS_API_DURATION.get());
    check(get_deadline_for_status_request(&r, start), start, *MAX_STATUS_REQUEST_DURATION.get());
    check(get_deadline_for_query(&r, start), start, *MAX_QUERY_DURATION.get());

    let r = request_with_form("timeout=1s");
    let second = Duration::from_secs(1);
    check(get_deadline_for_export(&r, start), start, second);
    check(get_deadline_for_labels_api(&r, start), start, second);
    check(get_deadline_for_status_request(&r, start), start, second);
    check(get_deadline_for_query(&r, start), start, second);
}
