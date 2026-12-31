use esm_gotemplate::time::{Duration, Time};
use esm_protocol::promrelabel::{ParsedConfigs, parse_relabel_configs_data};

use super::super::flags::SANITIZE_LABEL_NAMES;
use super::*;
use crate::datasource::Metric;
use crate::testutil::lock_globals;

const EXT_URL: &str = "https://foo.bar";

#[track_caller]
fn check(alert: Alert, annotations: &[(&str, &str)], want: &[(&str, &str)]) {
    let annotations = strings(annotations);
    validate_templates(&annotations).unwrap();
    let query = |_: &str| {
        let metric = |foo: &str, baz: &str, value: f64| Metric {
            labels: labels(&[("foo", foo), ("baz", baz)]),
            values: vec![value],
            timestamps: vec![1],
        };
        Ok(vec![metric("bar", "qux", 1.0), metric("garply", "fred", 2.0)])
    };
    let (got, result) = alert.exec_template(Some(Arc::new(query)), &alert.labels, &annotations);
    result.unwrap();
    assert_eq!(got, strings(want));
}

#[test]
fn alert_exec_template() {
    let _lock = lock_globals();
    init(strings(&[("cluster", "prod"), ("dc", "east")]), EXT_URL).unwrap();
    check_plain_and_labels();
    check_expressions_and_queries();
    check_external_and_ids();
    check_active_at();
}

fn check_plain_and_labels() {
    // empty-alert
    check(Alert::default(), &[], &[]);

    // no-template
    let texts = [("summary", "it's a test summary"), ("description", "it's a test description")];
    check(Alert { value: 1e4, labels: strings(&[("instance", "localhost")]), ..Alert::default() }, &texts, &texts);

    // label-template
    check(
        Alert {
            value: 1e4,
            labels: strings(&[("job", "staging"), ("instance", "localhost")]),
            for_: Duration(5 * Duration::MINUTE.0),
            ..Alert::default()
        },
        &[
            ("summary", "Too high connection number for {{$labels.instance}} for job {{$labels.job}}"),
            ("description", "It is {{ $value }} connections for {{$labels.instance}} for more than {{ .For }}"),
        ],
        &[
            ("summary", "Too high connection number for localhost for job staging"),
            ("description", "It is 10000 connections for localhost for more than 5m0s"),
        ],
    );

    // label template override
    check(
        Alert { value: 1e4, ..Alert::default() },
        &[
            (
                "summary",
                r#"{{- define "default.template" -}} {{ printf "summary" }} {{- end -}} {{ template "default.template" . }}"#,
            ),
            ("description", r#"{{ template "default.template" . }}"#),
            ("value", "{{$value }}"),
        ],
        &[("summary", "summary"), ("description", ""), ("value", "10000")],
    );
}

fn check_expressions_and_queries() {
    // expression-template
    check(
        Alert { expr: r#"vm_rows{"label"="bar"}<0"#.to_owned(), ..Alert::default() },
        &[
            ("exprEscapedQuery", "{{ $expr|queryEscape }}"),
            ("exprEscapedPath", "{{ $expr|pathEscape }}"),
            ("exprEscapedJSON", "{{ $expr|jsonEscape }}"),
            ("exprEscapedQuotes", "{{ $expr|quotesEscape }}"),
            ("exprEscapedHTML", "{{ $expr|htmlEscape }}"),
        ],
        &[
            ("exprEscapedQuery", "vm_rows%7B%22label%22%3D%22bar%22%7D%3C0"),
            ("exprEscapedPath", "vm_rows%7B%22label%22=%22bar%22%7D%3C0"),
            ("exprEscapedJSON", r#""vm_rows{\"label\"=\"bar\"}\u003c0""#),
            ("exprEscapedQuotes", r#"vm_rows{\"label\"=\"bar\"}\u003c0"#),
            ("exprEscapedHTML", "vm_rows{&quot;label&quot;=&quot;bar&quot;}&lt;0"),
        ],
    );

    // interval-template
    check(
        Alert { interval: Duration::from_secs(10), ..Alert::default() },
        &[("interval", "{{ .Interval }}"), ("intervalVariable", "{{ $interval }}")],
        &[("interval", "10s"), ("intervalVariable", "10s")],
    );

    // query
    check(
        Alert { expr: r#"vm_rows{"label"="bar"}>0"#.to_owned(), ..Alert::default() },
        &[
            ("summary", r#"{{ query "foo" | first | value }}"#),
            ("desc", r#"{{ range query "bar" }}{{ . | label "foo" }} {{ . | value }};{{ end }}"#),
        ],
        &[("summary", "1"), ("desc", "bar 1;garply 2;")],
    );
}

fn check_external_and_ids() {
    // external
    check(
        Alert { value: 1e4, labels: strings(&[("job", "staging"), ("instance", "localhost")]), ..Alert::default() },
        &[
            ("url", "{{ $externalURL }}"),
            ("summary", "Issues with {{$labels.instance}} (dc-{{$externalLabels.dc}}) for job {{$labels.job}}"),
            (
                "description",
                "It is {{ $value }} connections for {{$labels.instance}} (cluster-{{$externalLabels.cluster}})",
            ),
        ],
        &[
            ("url", EXT_URL),
            ("summary", "Issues with localhost (dc-east) for job staging"),
            ("description", "It is 10000 connections for localhost (cluster-prod)"),
        ],
    );

    // alert and group IDs
    check(
        Alert { id: 42, group_id: 24, ..Alert::default() },
        &[("url", "/api/v1/alert?alertID={{$alertID}}&groupID={{$groupID}}")],
        &[("url", "/api/v1/alert?alertID=42&groupID=24")],
    );

    // Datasource type
    check(
        Alert { kind: "vlogs".to_owned(), expr: "up".to_owned(), ..Alert::default() },
        &[(
            "grafana_url",
            r#"vm-grafana.com/explore?left={"datasource":"{{ if eq .Type "vlogs" }}VictoriaLogs{{ else }}VictoriaMetrics{{ end }}","queries":[{"expr":"{{ .Expr }}"}]}"#,
        )],
        &[("grafana_url", r#"vm-grafana.com/explore?left={"datasource":"VictoriaLogs","queries":[{"expr":"up"}]}"#)],
    );
}

fn check_active_at() {
    let alert = || Alert { active_at: Time::utc_date(2022, 8, 19, 20, 34, 58, 651_387_237), ..Alert::default() };

    // ActiveAt time
    check(
        alert(),
        &[("diagram", "![](http://example.com?render={{$activeAt.Unix}}")],
        &[("diagram", "![](http://example.com?render=1660941298")],
    );

    // ActiveAt time is nil
    check(Alert::default(), &[("default_time", "{{$activeAt}}")], &[("default_time", "0001-01-01 00:00:00 +0000 UTC")]);

    // ActiveAt custom format
    check(
        alert(),
        &[("fire_time", r#"{{$activeAt.Format "2006/01/02 15:04:05"}}"#)],
        &[("fire_time", "2022/08/19 20:34:58")],
    );

    // ActiveAt query range
    check(
        alert(),
        &[(
            "grafana_url",
            r#"vm-grafana.com?from={{($activeAt.Add (parseDurationTime "1h")).Unix}}&to={{($activeAt.Add (parseDurationTime "-1h")).Unix}}"#,
        )],
        &[("grafana_url", "vm-grafana.com?from=1660944898&to=1660937698")],
    );
}

#[test]
fn alert_to_prom_labels() {
    let _lock = lock_globals();
    let f = |input: &[(&str, &str)], want: &[(&str, &str)], relabel: Option<&ParsedConfigs>| {
        let alert = Alert { labels: strings(input), ..Alert::default() };
        assert_eq!(alert.apply_relabeling_if_needed(relabel), labels(want));
    };

    f(&[], &[], None);
    f(&[("foo", "bar"), ("a", "baz")], &[("a", "baz"), ("foo", "bar")], None);
    let special = [("foo.bar", "baz"), ("service!name", "qux")];
    f(&special, &[("foo_bar", "baz"), ("service_name", "qux")], None);
    {
        let _flag = SANITIZE_LABEL_NAMES.change(false);
        f(&special, &special, None);
    }

    let configs = parse_relabel_configs_data(
        br#"
- target_label: "foo"
  replacement: "aaa"
- action: labeldrop
  regex: "env.*"
"#,
    )
    .unwrap();
    f(&[("a", "baz")], &[("a", "baz"), ("foo", "aaa")], Some(&configs));
    f(&[("foo", "bar"), ("a", "baz")], &[("a", "baz"), ("foo", "aaa")], Some(&configs));
    f(
        &[("qux", "bar"), ("env", "prod"), ("environment", "production")],
        &[("foo", "aaa"), ("qux", "bar")],
        Some(&configs),
    );
}
