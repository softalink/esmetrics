//! Error responses and their log messages.
use std::borrow::Cow;
use std::io::Write;

use esm_runtime::gofmt::Quoted;
use esm_runtime::logger;
use esm_runtime::redact;

use super::prometheus::UserReadableError;
use super::request::Request;
use super::response::ResponseWriter;
use crate::url::{Url, query_escape_bytes};

pub use esm_util::httperror::ErrorWithStatusCode;

/// Makes `err` be sent with `status_code`.
pub fn with_status_code(err: anyhow::Error, status_code: u16) -> anyhow::Error {
    ErrorWithStatusCode { err, status_code }.into()
}

/// The first error of type `T` in `err`, looking inside the error wrappers of this module and
/// I/O errors, like Go's `errors.As`.
pub(crate) fn find_error<T: std::error::Error + 'static>(err: &anyhow::Error) -> Option<&T> {
    // anyhow's own downcast also sees context values, which `chain` hides.
    if let Some(e) = err.chain().find_map(|e| e.downcast_ref::<T>()) {
        return Some(e);
    }
    err.chain().find_map(|e| {
        if let Some(w) = e.downcast_ref::<ErrorWithStatusCode>() {
            return find_error(&w.err);
        }
        if let Some(w) = e.downcast_ref::<UserReadableError>() {
            return find_error(&w.err);
        }
        e.downcast_ref::<std::io::Error>()?.get_ref()?.downcast_ref::<T>()
    })
}

/// The status code of an [`ErrorWithStatusCode`] in `err`.
pub(crate) fn status_code_of(err: &anyhow::Error) -> Option<u16> {
    err.downcast_ref::<ErrorWithStatusCode>().or_else(|| find_error::<ErrorWithStatusCode>(err)).map(|e| e.status_code)
}

/// The quoted remote address, with `X-Forwarded-For` if any. Both are untrusted input.
pub fn get_quoted_remote_addr(r: &Request) -> String {
    let mut addr = r.remote_addr.clone();
    let forwarded = r.header("X-Forwarded-For");
    if !forwarded.is_empty() {
        addr.push_str(", X-Forwarded-For: ");
        addr.push_str(forwarded);
    }
    esm_util::stringsutil::json_string(&addr)
}

/// Whether the request parameter `name` holds a credential: `authKey`, the `api_key` of DataDog
/// agents, the password `p` of InfluxDB v1 clients, a token and the like.
pub fn is_secret_param(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b"p") || redact::is_secret_name(name)
}

/// `uri` with URL credentials and the secrets of its query hidden.
pub fn mask_request_uri(uri: &str) -> String {
    // A request for a proxy has an absolute URI, which may carry userinfo.
    let uri = if uri.starts_with('/') { Cow::Borrowed(uri) } else { redact::url(uri) };
    match uri.split_once('?') {
        Some((path, query)) => format!("{path}?{}", redact::query_values(query, is_secret_param)),
        None => uri.into_owned(),
    }
}

/// [`Url::redacted`] which also hides the other parameters masked by [`get_request_uri`].
pub fn redacted_url(url: &Url) -> String {
    let raw_query = redact::query_values(&url.raw_query, is_secret_param).into_owned();
    Url { raw_query, ..url.clone() }.redacted()
}

/// The request URI, with the body parameters of a `POST` appended. Secrets are masked in both,
/// for every method; Go only masks `authKey` in the body.
/// Consumes a form body which wasn't parsed yet.
pub fn get_request_uri(r: &mut Request) -> String {
    let mut uri = mask_request_uri(&r.request_uri);
    if r.method != "POST" {
        return uri;
    }
    let mut args = String::new();
    for (k, v) in r.post_form().iter_bytes() {
        if !args.is_empty() {
            args.push('&');
        }
        args.push_str(&query_escape_bytes(k));
        args.push('=');
        if is_secret_param(k) {
            args.push_str("secret");
            continue;
        }
        match redact::query_value(&String::from_utf8_lossy(v), &redact::is_secret_name, "secret") {
            Cow::Owned(masked) => args.push_str(&query_escape_bytes(masked.as_bytes())),
            Cow::Borrowed(_) => args.push_str(&query_escape_bytes(v)),
        }
    }
    if args.is_empty() {
        return uri;
    }
    uri.push(if uri.contains('?') { '&' } else { '?' });
    uri + &args
}

/// Logs `message` with the client address and the request URI.
#[track_caller]
pub fn log_http_error(r: &mut Request, message: &str) {
    let addr = get_quoted_remote_addr(r);
    let uri = get_request_uri(r);
    logger::warnf_skipframes(
        "remoteAddr: {}; requestURI: {}; {}",
        format_args!("remoteAddr: {addr}; requestURI: {uri}; {message}"),
    );
}

/// `LogError`
#[track_caller]
pub fn log_error(r: &mut Request, message: &str) {
    let uri = get_request_uri(r);
    let addr = get_quoted_remote_addr(r);
    logger::errorf_skipframes(
        "uri: {}, remote address: {}: {}",
        format_args!("uri: {uri}, remote address: {}: {message}", Quoted(&addr)),
    );
}

/// Returns [`log_error`] for use while the body of `r` is read. So the parameters in a form body are left out.
pub fn error_logger(r: &Request) -> impl Fn(&str) + Send + Sync + 'static {
    let uri = mask_request_uri(&r.request_uri);
    let addr = get_quoted_remote_addr(r);
    move |message| esm_runtime::errorf!("uri: {}, remote address: {}: {}", uri, Quoted(&addr), message)
}

/// Logs `err` and sends it to the client, like Go's `httpserver.Errorf`.
#[track_caller]
pub fn errorf(w: &mut ResponseWriter, r: &mut Request, err: &anyhow::Error) {
    log_http_error(r, &format!("{err:#}"));
    send_error(w, err);
}

/// Sends `err` without logging it, with status 400 unless it has an [`ErrorWithStatusCode`].
pub fn send_error(w: &mut ResponseWriter, err: &anyhow::Error) {
    let message = format!("{err:#}");
    let status = status_code_of(err).unwrap_or(400);
    if w.started() {
        // The status is gone already, so the message goes into the body and the connection is
        // broken for the client to notice. Escaped, since it may contain user input.
        let _ = write!(w, "\n{}\n", html_escape(&message));
        w.abort();
        return;
    }
    w.error(&message, status);
}

/// Go's `html.EscapeString`.
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            c => out.push(c),
        }
    }
    out
}

/// Redirects to `url`, which may be relative.
pub fn redirect(w: &mut ResponseWriter, url: &str) {
    w.set_header("Location", url);
    // Not 301, which browsers cache.
    w.write_header(302);
}

/// Writes a list of `(path, description)` links as HTML.
pub fn write_api_help(out: &mut impl Write, paths: &[(&str, &str)]) -> std::io::Result<()> {
    for (path, doc) in paths {
        write!(out, "<a href={}>{path}</a> - {doc}<br/>", Quoted(path))?;
    }
    Ok(())
}
