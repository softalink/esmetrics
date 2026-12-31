//! Helpers for headers and log messages of requests.
use std::borrow::Cow;
use std::time::Duration;

use esm_http::headers::{Headers, canonical_header_key};
use esm_http::httpserver::{Request, get_quoted_remote_addr, get_request_uri, is_secret_param, mask_request_uri};
use esm_http::netutil::split_host_port;
use esm_http::url::Url;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{infof, redact};

use super::config::{Header, UserInfo, basic_auth_token};

/// Hop-by-hop headers. These are removed when sent to the backend.
/// As of RFC 7230, hop-by-hop headers are required to appear in the
/// Connection header field. These are the headers defined by the
/// obsoleted RFC 2616 (section 13.5.1) and are used for backward
/// compatibility.
const HOP_HEADERS: [&str; 9] = [
    "Connection",
    "Proxy-Connection", // non-standard but still sent by libcurl and rejected by e.g. google
    "Keep-Alive",
    "Proxy-Authenticate",
    "Proxy-Authorization",
    "Te",
    "Trailer", // not Trailers; https://www.rfc-editor.org/errata_search.php?eid=4522
    "Transfer-Encoding",
    "Upgrade",
];

fn is_hop_header(name: &str, connection: &str) -> bool {
    let is = |h: &str| h.eq_ignore_ascii_case(name);
    HOP_HEADERS.into_iter().any(is) || connection.split(',').any(|h| is(h.trim()))
}

/// The headers without those which only concern a single connection, with the names spelled as Go does.
pub(super) fn without_hop_headers(h: &Headers) -> Headers {
    let connection = h.values("Connection").collect::<Vec<_>>().join(",");
    let mut out = Headers::new();
    for (name, value) in h.iter_bytes().filter(|(name, _)| !is_hop_header(name, &connection)) {
        out.add_bytes(&canonical_header_key(name), value);
    }
    out
}

/// The headers for the backend.
pub(super) fn sanitize_request_headers(r: &Request, remove_forwarded_for: bool) -> Headers {
    let mut h = without_hop_headers(&r.headers);
    if let Ok((client_ip, _)) = split_host_port(&r.remote_addr) {
        // If we aren't the first proxy retain prior
        // X-Forwarded-For information as a comma+space
        // separated list and fold multiple headers into one.
        let prior = h.values("X-Forwarded-For").filter(|_| !remove_forwarded_for);
        let addrs = prior.chain([client_ip]).collect::<Vec<_>>().join(", ");
        h.set("X-Forwarded-For", &addrs);
    }
    h
}

/// Sets the configured headers. Empty values delete them.
pub(super) fn update_headers_by_config(h: &mut Headers, config: &[Header]) {
    for header in config {
        if header.value.is_empty() {
            h.remove(&header.name);
        } else {
            h.set(&canonical_header_key(&header.name), &header.value);
        }
    }
}

/// The tokens of a request in the form of the config: from the headers and from the userinfo of the URL.
pub(super) fn auth_tokens_from_request(r: &Request, header_names: &[String]) -> Vec<String> {
    let default = ["Authorization".to_owned()];
    let header_names = if header_names.is_empty() { &default[..] } else { header_names };
    let mut tokens: Vec<String> = header_names
        .iter()
        .map(|name| r.header(name))
        .filter(|value| !value.is_empty())
        .map(|value| match value.strip_prefix("Token ") {
            // Handle InfluxDB's proprietary token authentication scheme as a bearer token authentication
            // See https://docs.influxdata.com/influxdb/v2.0/api/
            Some(token) => format!("http_auth:Bearer {token}"),
            None => format!("http_auth:{value}"),
        })
        .collect();
    // Authorization via http://user:pass@hostname/path
    if let Some(user) = r.url.user.as_ref().filter(|u| !u.username.is_empty()) {
        tokens.push(basic_auth_token(&user.username, user.password.as_deref().unwrap_or("")));
    }
    tokens
}

/// `tokens` as errors show them: Go prints the credentials.
pub(super) fn masked_tokens(tokens: &[String]) -> String {
    let mask = |token: &String| {
        // Only well-known schemes are shown, since anything else may be the secret itself.
        let value = token.strip_prefix("http_auth:").unwrap_or(token);
        let scheme = value.split_once(' ').map(|(scheme, _)| scheme);
        let scheme = ["Basic", "Bearer"].into_iter().find(|s| scheme.is_some_and(|got| got.eq_ignore_ascii_case(s)));
        let masked = scheme.map_or("http_auth:xxxxx".to_owned(), |s| format!("http_auth:{s} xxxxx"));
        Quoted(&masked).to_string()
    };
    format!("[{}]", tokens.iter().map(mask).collect::<Vec<_>>().join(" "))
}

/// Whether the header holds credentials: by its name or as one of `auth_headers` with the tokens.
fn is_secret_header(name: &str, auth_headers: &[String]) -> bool {
    redact::is_secret_header(name) || auth_headers.iter().any(|h| h.eq_ignore_ascii_case(name))
}

/// The value of a header as logs and errors show it.
fn shown_header<'a>(name: &str, value: &'a str, auth_headers: &[String]) -> Cow<'a, str> {
    if is_secret_header(name, auth_headers) {
        "xxxxx".into()
    } else if name.eq_ignore_ascii_case("Referer") {
        // The URL of another request, whose parameters may be secret. It may lack the scheme.
        value
            .strip_prefix("//")
            .map_or_else(|| mask_request_uri(value), |v| format!("//{}", mask_request_uri(v)))
            .into()
    } else {
        value.into()
    }
}

/// Describes a request for `dump_request_on_errors`. Go shows the credentials too.
pub(super) fn debug_info(u: &Url, r: &Request, auth_headers: &[String]) -> String {
    let args = u.query().encode();
    let args = redact::query_values(&args, is_secret_param);
    let mut headers: Vec<_> = r.headers.iter().map(|(name, value)| (canonical_header_key(name), value)).collect();
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    let headers: String = headers
        .into_iter()
        .map(|(name, value)| format!("{name}: {}\r\n", shown_header(&name, value, auth_headers)))
        .collect();
    format!(" (host: {}; path: {}; args: {}; headers:{headers})", Quoted(&r.host), Quoted(&u.path), Quoted(&args))
}

/// The headers of the access log.
fn logged_headers(h: &Headers, names: &[String], auth_headers: &[String]) -> String {
    let mut out = String::new();
    for name in names {
        for value in h.values(name) {
            // The name comes from the config, and quoting the value escapes everything unsafe.
            out += &format!(" headers.{name}={}", Quoted(&shown_header(name, value.trim(), auth_headers)));
        }
    }
    out
}

impl UserInfo {
    /// Writes a line to the access log if it is enabled.
    pub fn log_request(
        &self,
        r: &mut Request,
        user_name: &str,
        status: u16,
        duration: Duration,
        auth_headers: &[String],
    ) {
        let Some(access_log) = &self.access_log else { return };
        if access_log.skip_status_codes.contains(&i64::from(status)) {
            return;
        }
        let headers = logged_headers(&r.headers, &access_log.headers, auth_headers);
        let remote_addr = get_quoted_remote_addr(r);
        let request_uri = get_request_uri(r);
        infof!(
            "access_log request_host={} request_uri={} status_code={} remote_addr={} user_agent={} referer={} duration_ms={} username={}{}",
            Quoted(&r.host),
            Quoted(&request_uri),
            status,
            remote_addr,
            Quoted(r.header("User-Agent")),
            Quoted(&shown_header("Referer", r.header("Referer"), auth_headers)),
            duration.as_millis(),
            Quoted(user_name),
            headers
        );
    }
}
