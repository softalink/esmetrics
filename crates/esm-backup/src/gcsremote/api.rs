//! Requests of the Cloud Storage API with their errors and retries.
use std::fmt;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use esm_http::client::{Request, Response};

use super::auth::{Env, TokenSource};
use crate::context::Canceled;
use crate::net::{HttpClient, read_body};

/// The longest part of an unknown response shown in errors.
const MAX_SHOWN_BODY: usize = 1024;

/// An unsuccessful response, or a failure to get one.
#[derive(Debug)]
pub(super) struct ApiError {
    /// 0 without a response.
    pub status: u16,
    text: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// The text is that of `googleapi.Error`.
    fn from_response(status: u16, body: &[u8]) -> ApiError {
        let json: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        let error = &json["error"];
        let message = error["message"].as_str().unwrap_or("");
        let errors: Vec<(&str, &str)> = error["errors"].as_array().map_or(Vec::new(), |errors| {
            errors.iter().map(|e| (e["reason"].as_str().unwrap_or(""), e["message"].as_str().unwrap_or(""))).collect()
        });
        let text = match errors[..] {
            [] if message.is_empty() => {
                let shown = String::from_utf8_lossy(&body[..body.len().min(MAX_SHOWN_BODY)]);
                format!("googleapi: got HTTP response code {status} with body: {shown}")
            }
            [] => format!("googleapi: Error {status}: {message}"),
            [(reason, m)] if m == message => format!("googleapi: Error {status}: {message}, {reason}"),
            _ => {
                let details = errors.iter().map(|(reason, m)| format!("Reason: {reason}, Message: {m}\n"));
                format!("googleapi: Error {status}: {message}\nMore details:\n{}", details.collect::<String>())
            }
        };
        ApiError { status, text }
    }

    fn is_retryable(&self) -> bool {
        if self.status != 0 {
            return matches!(self.status, 408 | 429 | 500..=599);
        }
        let text = self.text.to_ascii_lowercase();
        let retryable = [
            "connection refused",
            "connection reset",
            "broken pipe",
            "unexpected eof",
            "timed out",
            "tls handshake timeout",
            "temporary failure in name resolution",
            // WSAECONNABORTED, WSAECONNRESET, WSAETIMEDOUT, WSAECONNREFUSED and WSATRY_AGAIN, whose texts are translated.
            "(os error 10053)",
            "(os error 10054)",
            "(os error 10060)",
            "(os error 10061)",
            "(os error 11002)",
        ];
        retryable.iter().any(|s| text.contains(s))
    }
}

/// Whether `e` says that the object or the bucket doesn't exist.
pub(super) fn is_not_found(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>().is_some_and(|e| e.status == 404)
}

/// Reads the description of an object or a list. As in the library for Go, there must be one.
pub(super) fn read_json(response: &mut Response) -> Result<serde_json::Value> {
    let body = read_body(response)?;
    serde_json::from_slice(&body).map_err(|e| anyhow!("cannot parse the response of {} bytes: {e}", body.len()))
}

/// `gax.Backoff`: random pauses with an exponentially growing limit.
struct Backoff {
    limit: Duration,
    max: Duration,
    multiplier: u32,
}

impl Backoff {
    fn pause(&mut self) -> Duration {
        let pause = self.limit.mul_f64(rand::random::<f64>());
        self.limit = (self.limit * self.multiplier).min(self.max);
        pause
    }
}

pub(super) struct Api {
    pub http: HttpClient,
    /// `None` for an emulator.
    tokens: Option<TokenSource>,
    /// The scheme with the host.
    pub base_url: String,
    /// One second, except of tests.
    pub backoff_unit: Duration,
}

impl Api {
    pub fn new(http: HttpClient, creds_file_path: &str, env: Env<'_>) -> Result<Api> {
        let backoff_unit = Duration::from_secs(1);
        if let Some(host) = env("STORAGE_EMULATOR_HOST") {
            let base_url = if host.contains("://") { host } else { format!("http://{host}") };
            let base_url = base_url.trim_end_matches('/').to_owned();
            return Ok(Api { http, tokens: None, base_url, backoff_unit });
        }
        let tokens = TokenSource::new(http.clone(), creds_file_path, env)?;
        let base_url = "https://storage.googleapis.com".to_owned();
        Ok(Api { http, tokens: Some(tokens), base_url, backoff_unit })
    }

    /// A request for `path_and_query` of the API.
    pub fn request(&self, method: &str, path_and_query: &str) -> Result<Request> {
        let url = format!("{}{path_and_query}", self.base_url);
        // The parser quotes the URL in its errors.
        Request::new(method, &url).map_err(|_| anyhow!("cannot parse the url of the storage"))
    }

    /// Sends `request` until it succeeds or fails with a permanent error.
    pub fn call(&self, request: &Request) -> Result<Response> {
        let max = self.backoff_unit * 180;
        self.call_with(request, None, Backoff { limit: self.backoff_unit, max, multiplier: 3 }, |_| false)
    }

    /// [`call`](Self::call) for a chunk of an upload, whose retries are limited by `deadline`.
    pub fn call_chunk(&self, request: &Request, deadline: Duration) -> Result<Response> {
        let max = self.backoff_unit * 180;
        let deadline = Some(Instant::now() + deadline);
        let backoff = Backoff { limit: self.backoff_unit, max, multiplier: 3 };
        // The status means that the upload isn't complete.
        self.call_with(request, deadline, backoff, |status| status == 308)
    }

    /// [`call`](Self::call) with the response in JSON.
    pub fn call_json(&self, request: &Request) -> Result<serde_json::Value> {
        read_json(&mut self.call(request)?)
    }

    fn call_with(
        &self,
        request: &Request,
        deadline: Option<Instant>,
        mut backoff: Backoff,
        is_expected: impl Fn(u16) -> bool,
    ) -> Result<Response> {
        let mut attempt = 1;
        loop {
            let e = match self.attempt(request)? {
                Ok(response) if (200..300).contains(&response.status) => return Ok(response),
                Ok(response) if (300..400).contains(&response.status) && is_expected(response.status) => {
                    return Ok(response);
                }
                Ok(mut response) => match read_body(&mut response) {
                    Ok(body) => ApiError::from_response(response.status, &body),
                    Err(e) => ApiError { status: 0, text: e.to_string() },
                },
                Err(e) => e,
            };
            self.http.ctx.check()?;
            let is_late = deadline.is_some_and(|d| Instant::now() >= d);
            if !e.is_retryable() || is_late {
                if attempt > 1 && deadline.is_some() {
                    let text = format!("chunk upload failed after {attempt} attempts, final error: {e}");
                    return Err(ApiError { text, ..e }.into());
                }
                return Err(e.into());
            }
            self.http.ctx.sleep(backoff.pause())?;
            attempt += 1;
        }
    }

    /// The outer error is final.
    fn attempt(&self, request: &Request) -> Result<Result<Response, ApiError>> {
        let mut request = request.clone();
        if let Some(tokens) = &self.tokens {
            request.headers.set("Authorization", &format!("Bearer {}", tokens.token()?));
        }
        match self.http.send(request) {
            Ok(response) => Ok(Ok(response)),
            Err(e) if e.is::<Canceled>() => Err(e),
            Err(e) => Ok(Err(ApiError { status: 0, text: format!("{e:#}") })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_failures_without_a_response() {
        let f = |text: &str, want: bool| {
            assert_eq!(ApiError { status: 0, text: text.to_owned() }.is_retryable(), want, "{text}");
        };
        f("dial tcp4: failed to lookup address information: Temporary failure in name resolution", true);
        f("dial tcp4: failed to lookup address information: Name or service not known", false);
        f("dial tcp4 127.0.0.1:1: Connection refused (os error 111)", true);
        f("Get \"http://h/\": unexpected EOF", true);
        f("invalid peer certificate: UnknownIssuer", false);
    }
}
