//! Errors in the format of the Prometheus querying API,
//! <https://prometheus.io/docs/prometheus/latest/querying/api/#format-overview>.
use std::io::Write;

use super::errors::{ErrorWithStatusCode, with_status_code};
use super::request::Request;
use super::response::ResponseWriter;

/// An error returned to the user without the added context.
#[derive(Debug)]
pub struct UserReadableError {
    pub err: anyhow::Error,
}

impl std::fmt::Display for UserReadableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.err)
    }
}

impl std::error::Error for UserReadableError {}

/// Status 400, for missing or incorrect parameters.
pub fn invalid_param_error(err: anyhow::Error) -> anyhow::Error {
    with_status_code(err, 400)
}

/// Appends the JSON error response to `out`.
pub fn write_prometheus_error_response(out: &mut String, status: u16, message: &str) {
    out.push_str(&format!(r#"{{"status":"error","errorType":"{status}","error": "#));
    out.push_str(&vm_util::stringsutil::json_string(message));
    out.push('}');
}

/// Sends `err` with status 422 unless it has an [`ErrorWithStatusCode`].
pub fn send_prometheus_error(w: &mut ResponseWriter, _r: &Request, err: &anyhow::Error) {
    w.set_header("Content-Type", "application/json");
    let status = err.downcast_ref::<ErrorWithStatusCode>().map_or(422, |e| e.status_code);
    w.write_header(status);
    let message = match err.downcast_ref::<UserReadableError>() {
        Some(e) => e.to_string(),
        None => format!("{err:#}"),
    };
    let mut body = String::new();
    write_prometheus_error_response(&mut body, status, &message);
    let _ = w.write_all(body.as_bytes());
}
