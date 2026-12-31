//! Helpers for the rules.
use esm_http::client::Request;
use esm_http::headers::canonical_header_key;
use esm_protocol::prompb::Sample;

use crate::datasource::{Label, QueryResult};
use crate::remotewrite::TimeSeries;

/// A series with sorted labels. The timestamps are in seconds.
pub(super) fn new_time_series(values: &[f64], timestamps: &[i64], mut labels: Vec<Label>) -> TimeSeries {
    labels.sort_by(|a, b| a.name.cmp(&b.name));
    let sample = |(value, ts): (&f64, &i64)| Sample { value: *value, timestamp: ts.saturating_mul(1000) };
    TimeSeries { labels, samples: values.iter().zip(timestamps).map(sample).collect() }
}

const SECRET_WORDS: [&str; 5] = ["auth", "pass", "key", "secret", "token"];

/// Whether the header may hold a credential.
pub(super) fn is_secret_header(name: &str) -> bool {
    let name = name.to_lowercase();
    SECRET_WORDS.iter().any(|w| name.contains(w)) || esm_runtime::redact::is_secret_header(&name)
}

/// The command which repeats the request. Go shows the credentials with -datasource.showURL, while they are always
/// hidden here.
pub(super) fn request_to_curl(req: &Request) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let url = req.url.redacted();
    let url = if req.url.scheme.is_empty() { format!("http://{}{url}", req.effective_host()) } else { url };
    let mut parts = vec!["curl".to_owned()];
    if req.url.scheme == "https" {
        parts.push("-k".to_owned());
    }
    parts.push(format!("-X {}", req.method));
    let mut names: Vec<&str> = req.headers.iter().map(|(name, _)| name).collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let value = if is_secret_header(name) {
            "<secret>".to_owned()
        } else {
            req.headers.values(name).collect::<Vec<_>>().join(" ")
        };
        parts.push(format!("-H {}", quote(&format!("{}: {value}", canonical_header_key(name)))));
    }
    parts.push(quote(&url));
    parts.join(" ")
}

pub(super) fn is_partial_response(res: &QueryResult) -> bool {
    res.is_partial == Some(true)
}
