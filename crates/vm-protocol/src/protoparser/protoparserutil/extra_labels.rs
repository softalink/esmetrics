use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::prompb::Label;
use crate::quote_bytes as q;

/// Returns the labels from the `extra_label=name=value` query args and the Pushgateway-style
/// labels from the decoded request path (<https://github.com/prometheus/pushgateway#url>).
pub fn get_extra_labels(path: &str, query_args: &[(String, String)]) -> Result<Vec<Label<'static>>> {
    let mut labels = get_pushgateway_labels(path)
        .with_context(|| format!("cannot parse pushgateway-style labels from {}", q(path.as_bytes())))?;
    for (_, label) in query_args.iter().filter(|(k, v)| k == "extra_label" && !v.is_empty()) {
        let Some((name, value)) = label.split_once('=') else {
            bail!("`extra_label` query arg must have the format `name=value`; got {}", q(label.as_bytes()));
        };
        labels.push(Label::owned(name, value));
    }
    Ok(labels)
}

fn get_pushgateway_labels(path: &str) -> Result<Vec<Label<'static>>> {
    let Some(n) = path.find("/metrics/job") else {
        return Ok(Vec::new());
    };
    let mut s = &path[n + "/metrics/".len()..];
    if !s.starts_with("job/") && !s.starts_with("job@base64/") {
        return Ok(Vec::new());
    }
    let mut labels = Vec::new();
    while !s.is_empty() {
        let Some((mut name, rest)) = s.split_once('/') else {
            bail!("missing value for label {}", q(s.as_bytes()));
        };
        let (value, rest) = rest.split_once('/').unwrap_or((rest, ""));
        s = rest;
        let mut value = value.as_bytes().to_vec();
        if let Some(stripped) = name.strip_suffix("@base64") {
            name = stripped;
            let end = value.iter().rposition(|&c| c != b'=').map_or(0, |i| i + 1);
            value = URL_SAFE_NO_PAD.decode(&value[..end]).with_context(|| {
                format!("cannot base64-decode value={} for label={}", q(&value), q(name.as_bytes()))
            })?;
        }
        // Labels with empty values are skipped.
        if !value.is_empty() {
            labels.push(Label::owned(name, value));
        }
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protoparser::protoparserutil::parse_request_uri;

    fn labels_string(labels: &[Label]) -> String {
        let mut a: Vec<String> =
            labels.iter().map(|l| format!("{}={}", String::from_utf8_lossy(&l.name), q(&l.value))).collect();
        a.sort();
        format!("{{{}}}", a.join(","))
    }

    #[test]
    fn get_extra_labels_success() {
        let f = |uri: &str, want: &str| {
            let (path, args) = parse_request_uri(uri);
            let labels = get_extra_labels(&path, &args).unwrap();
            assert_eq!(labels_string(&labels), want, "{uri}");
        };
        f("", r#"{}"#);
        f("/foo/bar", r#"{}"#);
        f("/foo?extra_label=foo=bar", r#"{foo="bar"}"#);
        f("/foo?extra_label=a=x&extra_label=b=y", r#"{a="x",b="y"}"#);
        f("/foo?extra_label=", r#"{}"#);
        f("/foo?extra_label=&extra_label=a=x", r#"{a="x"}"#);
        f("/metrics/job/foo", r#"{job="foo"}"#);
        f("/metrics/job/foo?extra_label=a=b", r#"{a="b",job="foo"}"#);
        f("/metrics/job/foo/b/bcd?extra_label=a=b&extra_label=qwe=rty", r#"{a="b",b="bcd",job="foo",qwe="rty"}"#);
        f(
            "/metrics/job/titan/name/%CE%A0%CF%81%CE%BF%CE%BC%CE%B7%CE%B8%CE%B5%CF%8D%CF%82",
            r#"{job="titan",name="Προμηθεύς"}"#,
        );
        f("/metrics/job/titan/name@base64/zqDPgc6_zrzOt864zrXPjc-C", r#"{job="titan",name="Προμηθεύς"}"#);
    }

    #[test]
    fn get_pushgateway_labels_success() {
        let f = |path: &str, want: &str| {
            let labels = get_pushgateway_labels(path).unwrap();
            assert_eq!(labels_string(&labels), want, "{path}");
        };
        f("", "{}");
        f("/foo/bar", "{}");
        f("/metrics/foo/bar", "{}");
        f("/metrics/job", "{}");
        f("/metrics/job@base64", "{}");
        f("/metrics/job/", "{}");
        f("/metrics/job/foo", r#"{job="foo"}"#);
        f("/foo/metrics/job/foo", r#"{job="foo"}"#);
        f("/api/v1/import/prometheus/metrics/job/foo", r#"{job="foo"}"#);
        f("/foo/metrics/job@base64/Zm9v", r#"{job="foo"}"#);
        f("/foo/metrics/job/x/a/foo/aaa/bar", r#"{a="foo",aaa="bar",job="x"}"#);
        f("/foo/metrics/job/x/a@base64/Zm9v", r#"{a="foo",job="x"}"#);
        f(
            "/metrics/job/test/region@base64/YXotc291dGhlYXN0LTEtZjAxL3d6eS1hei1zb3V0aGVhc3QtMQ",
            r#"{job="test",region="az-southeast-1-f01/wzy-az-southeast-1"}"#,
        );
        f("/metrics/job/test/empty@base64/=", r#"{job="test"}"#);
        f("/metrics/job/test/test@base64/PT0vPT0", r#"{job="test",test="==/=="}"#);
    }

    #[test]
    fn get_pushgateway_labels_failure() {
        let f = |path: &str| assert!(get_pushgateway_labels(path).is_err(), "{path}");
        // missing bar value
        f("/metrics/job/foo/bar");
        // invalid base64 encoding for job
        f("/metrics/job@base64/#$%");
        // invalid base64 encoding for non-job label
        f("/metrics/job/foo/bar@base64/#$%");
    }
}
