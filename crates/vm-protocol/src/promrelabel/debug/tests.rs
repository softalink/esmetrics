// Generated from lib/promrelabel/debug_test.go.
use super::*;

#[test]
fn write_relabel_debug_support_formats() {
    let f = |input: &str, rules: &str, want: &str| {
        let mut out = String::new();
        write_metric_relabel_debug(&mut out, input, rules, None);
        // Extract `resultingLabels` from the JSON and unescape the HTML.
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        let got = json["resultingLabels"]
            .as_str()
            .unwrap_or("")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&");
        assert_eq!(got, want, "{input}");
    };
    f(
        "metric_name",
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        "metric_name",
    );
    f(
        r#"metric_name{label1="value1"}"#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        r#"metric_name{label1="value1"}"#,
    );
    f(
        r#"{__name__="metric_name", label1="value1"}"#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        r#"metric_name{label1="value1"}"#,
    );
    f(
        r#"__name__="metric_name", label1="value1""#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        r#"metric_name{label1="value1"}"#,
    );
    f(
        r#"_name__="metric_name""#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        r#"{_name__="metric_name"}"#,
    );
    f(
        r#"{_name__="metric_name""#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        "",
    );
    f(
        r#"_name__="metric_name}""#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        "",
    );
    f(
        r#"metrics_name}""#,
        r#"
- action: labeldrop
  regex: "a_not_exist_label"
"#,
        "",
    );
    f(
        r#"{__name__="metric_name", drop_me_metrics_relabel="1", drop_me_remote_write_relabel="2"}"#,
        r#"
- action: labeldrop
  regex: "drop_me_metrics_relabel"

- action: labeldrop
  regex: "drop_me_remote_write_relabel"

- target_label: add_me_url_relabel
  replacement: added
"#,
        r#"metric_name{add_me_url_relabel="added"}"#,
    );
}
