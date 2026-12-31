//! Requests of the S3 REST API with their errors and retries.
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::awsapi::{hash_hex, sign_all_headers, xml};
use esm_http::client::{Request, Response};
use esm_http::httpserver::status_text;
use esm_http::url::{Url, query_escape};
use esm_runtime::clock;

use super::credentials::{Provider, dns_suffix};
use crate::context::Canceled;
use crate::net::{HttpClient, is_retryable_send_error, read_body};

const MAX_ATTEMPTS: u32 = 10;
/// In seconds.
const MAX_BACKOFF: u32 = 3 * 60;

/// The codes which are types in the AWS SDK for Go, so it prints them without `api error`.
const MODELED_ERRORS: &[&str] = &[
    "AccessDenied",
    "AnnotationLimitExceeded",
    "AnnotationNameTooLong",
    "BucketAlreadyExists",
    "BucketAlreadyOwnedByYou",
    "EncryptionTypeMismatch",
    "IdempotencyParameterMismatch",
    "InvalidAnnotationName",
    "InvalidObjectState",
    "InvalidPrefix",
    "InvalidRequest",
    "InvalidWriteOffset",
    "NoSuchAnnotation",
    "NoSuchBucket",
    "NoSuchKey",
    "NoSuchPart",
    "NoSuchUpload",
    "NotFound",
    "ObjectAlreadyInActiveTierError",
    "ObjectNotInActiveTierError",
    "TooManyParts",
    "UnsupportedMediaType",
];

/// The error of a failed operation, with the text of the AWS SDK for Go.
#[derive(Debug, Default)]
pub(super) struct ApiError {
    pub status: u16,
    /// Empty if the request didn't get a response.
    pub code: String,
    /// Another attempt can't fix it.
    is_final: bool,
    message: String,
    request_id: String,
    host_id: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { status, code, message, request_id, host_id, .. } = self;
        write!(f, "https response error StatusCode: {status}, RequestID: {request_id}, HostID: {host_id}, ")?;
        match code.as_str() {
            "" if !self.is_final => write!(f, "request send failed, {message}"),
            _ if self.is_final => f.write_str(message),
            c if MODELED_ERRORS.contains(&c) => write!(f, "{code}: {message}"),
            _ => write!(f, "api error {code}: {message}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    fn is_retryable(&self) -> bool {
        matches!(self.status, 429 | 500 | 502 | 503 | 504)
            || matches!(
                self.code.as_str(),
                "RequestTimeout"
                    | "RequestTimeoutException"
                    | "ExpiredToken"
                    | "InvalidToken"
                    | "IncompleteBody"
                    | "TooManyRequests"
                    | "Throttling"
                    | "ThrottlingException"
                    | "ThrottledException"
                    | "RequestThrottledException"
                    | "TooManyRequestsException"
                    | "ProvisionedThroughputExceededException"
                    | "TransactionInProgressException"
                    | "RequestLimitExceeded"
                    | "BandwidthLimitExceeded"
                    | "LimitExceededException"
                    | "RequestThrottled"
                    | "SlowDown"
                    | "PriorRequestNotComplete"
                    | "EC2ThrottledException"
            )
    }

    fn unparsable(response: &Response, e: &anyhow::Error) -> ApiError {
        let message = format!("deserialization failed, {e}");
        ApiError { is_final: true, message, ..ApiError::from_response(response, b"") }
    }

    fn from_response(response: &Response, body: &[u8]) -> ApiError {
        let root = xml::parse(body).ok().filter(|root| root.name == "Error").unwrap_or_default();
        let text = |name: &str| root.text_at(&[name]).to_owned();
        let (mut code, mut message) = (text("Code"), text("Message"));
        if code.is_empty() && message.is_empty() {
            // Responses without a description are named after their status.
            message = status_text(response.status).to_owned();
            code = message.replace(' ', "");
        }
        if code.is_empty() {
            code = "UnknownError".to_owned();
        }
        ApiError {
            status: response.status,
            code,
            is_final: false,
            message,
            request_id: response.headers.value("X-Amz-Request-Id").to_owned(),
            host_id: response.headers.value("X-Amz-Id-2").to_owned(),
        }
    }
}

/// Whether `e` comes from a response with the error `code`.
pub(super) fn is_error_code(e: &anyhow::Error, code: &str) -> bool {
    e.downcast_ref::<OperationError>().is_some_and(|e| e.code == code)
}

/// The delay before the next attempt, as `retry.NewExponentialJitterBackoff` calculates it.
fn backoff(attempt: u32, unit: Duration) -> Duration {
    if attempt > MAX_BACKOFF.ilog2() {
        return unit * MAX_BACKOFF;
    }
    unit.mul_f64(rand::random::<f64>() * f64::from(1u32 << attempt))
}

/// Percent-encodes all bytes of `s` except of the unreserved ones and `/`.
pub(super) fn escape_key(s: &str) -> String {
    s.split('/').map(|part| query_escape(part).replace('+', "%20")).collect::<Vec<_>>().join("/")
}

/// The location of a bucket.
#[derive(Clone, Debug)]
pub(super) struct Endpoint {
    base: Url,
    /// The escaped path of the bucket without a trailing slash.
    path: String,
}

/// Whether `bucket` may be a part of a host name. With TLS it can't have dots, since certificates cover one label.
fn is_virtual_hostable(bucket: &str, allow_dots: bool) -> bool {
    let is_label = |s: &str| {
        let is_inner = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
        !s.is_empty() && s.bytes().all(is_inner) && !s.starts_with('-') && !s.ends_with('-')
    };
    (3..=63).contains(&bucket.len())
        && (allow_dots || !bucket.contains('.'))
        && bucket.split('.').all(is_label)
        && bucket.parse::<std::net::Ipv4Addr>().is_err()
}

impl Endpoint {
    /// `custom` is the URL of another storage than AWS, or `""`.
    pub fn new(bucket: &str, region: &str, custom: &str, force_path_style: bool) -> Result<Endpoint> {
        let mut base = if custom.is_empty() {
            Url::parse(&format!("https://s3.{region}.{}", dns_suffix(region)))?
        } else {
            // The parser quotes the URL in its errors.
            let url =
                Url::parse(custom).ok().filter(|u| matches!(u.scheme.as_str(), "http" | "https") && !u.host.is_empty());
            url.ok_or_else(|| anyhow!("Custom endpoint `{}` was not a valid URI", esm_runtime::redact::url(custom)))?
        };
        let is_ip = base.hostname().parse::<std::net::IpAddr>().is_ok();
        let mut path = base.escaped_path().trim_end_matches('/').to_owned();
        if !force_path_style && !is_ip && is_virtual_hostable(bucket, base.scheme == "http") {
            base.host = format!("{bucket}.{}", base.host);
        } else {
            path = format!("{path}/{}", escape_key(bucket));
        }
        Ok(Endpoint { base, path })
    }

    pub fn url(&self, key: &str, query: &str) -> Result<Url> {
        let mut url = self.base.clone();
        let path = if key.is_empty() { self.path.clone() } else { format!("{}/{}", self.path, escape_key(key)) };
        url.set_path(if path.is_empty() { "/" } else { &path })?;
        url.raw_query = query.to_owned();
        Ok(url)
    }
}

/// An operation on `key`, or on the bucket if it is empty.
pub(super) struct Operation<'a> {
    /// The name in the API.
    pub name: &'static str,
    pub method: &'static str,
    pub key: &'a str,
    /// The escaped query string.
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Arc<[u8]>>,
}

impl<'a> Operation<'a> {
    pub fn new(name: &'static str, method: &'static str, key: &'a str) -> Self {
        Self { name, method, key, query: String::new(), headers: Vec::new(), body: None }
    }
}

/// A client for one bucket.
pub(super) struct Api {
    pub http: HttpClient,
    pub credentials: Provider,
    pub endpoint: Endpoint,
    pub region: String,
    /// One second, except of tests.
    pub backoff_unit: Duration,
}

impl Api {
    /// Performs `op` with retries and returns the successful response, whose body isn't read yet.
    pub fn call(&self, op: &Operation<'_>) -> Result<Response> {
        self.call_with(op, Ok)
    }

    /// [`call`](Self::call) for responses with XML. Some operations report errors with the status 200, so these are
    /// checked too.
    pub fn call_xml(&self, op: &Operation<'_>) -> Result<(Response, xml::Element)> {
        self.call_with(op, |mut response| {
            let body = read_body(&mut response).map_err(|e| send_error(format!("cannot read the response: {e}")))?;
            // The SDK takes text without any element for an empty response.
            if !body.contains(&b'<') {
                return Ok((response, xml::Element::default()));
            }
            let root = xml::parse(&body).map_err(|e| ApiError::unparsable(&response, &e))?;
            if root.name == "Error" {
                // As in the SDK, this counts as an internal error, so it is retried.
                return Err(ApiError { status: 500, ..ApiError::from_response(&response, &body) });
            }
            Ok((response, root))
        })
    }

    fn call_with<T>(&self, op: &Operation<'_>, check: impl Fn(Response) -> Result<T, ApiError>) -> Result<T> {
        let fail = |code: &str, text: String| -> anyhow::Error {
            let text = format!("operation error S3: {}, {text}", op.name);
            OperationError { text, code: code.to_owned() }.into()
        };
        let canceled = |e: anyhow::Error| fail("", format!("canceled, {e:#}"));
        let mut attempt = 1;
        loop {
            let e = match self.attempt(op) {
                Ok(result) => match result.and_then(&check) {
                    Ok(v) => return Ok(v),
                    Err(e) => e,
                },
                Err(e) if e.is::<Canceled>() => return Err(canceled(e)),
                Err(e) => return Err(fail("", format!("{e:#}"))),
            };
            // Reading of a response fails too after a cancel.
            self.http.ctx.check().map_err(canceled)?;
            if e.code == "ExpiredToken" {
                self.credentials.invalidate();
            }
            if e.is_final || !e.code.is_empty() && !e.is_retryable() {
                return Err(fail(&e.code, e.to_string()));
            }
            if attempt >= MAX_ATTEMPTS {
                return Err(fail(&e.code, format!("exceeded maximum number of attempts, {attempt}, {e}")));
            }
            self.http.ctx.sleep(backoff(attempt, self.backoff_unit)).map_err(canceled)?;
            attempt += 1;
        }
    }

    /// One attempt. The outer error is final.
    fn attempt(&self, op: &Operation<'_>) -> Result<Result<Response, ApiError>> {
        let mut request = Request::from_url(op.method, self.endpoint.url(op.key, &op.query)?);
        for (name, value) in &op.headers {
            request.headers.set(name, value);
        }
        let hash = hash_hex(op.body.as_deref().unwrap_or_default());
        request.headers.set("X-Amz-Content-Sha256", &hash);
        request.body.clone_from(&op.body);
        let creds = self.credentials.credentials()?;
        sign_all_headers(&mut request, "s3", &self.region, &hash, creds.signing(), clock::now_secs());
        let mut response = match self.http.send(request) {
            Ok(response) => response,
            Err(e) if is_retryable_send_error(&e) => return Ok(Err(send_error(format!("{e:#}")))),
            Err(e) => return Err(e),
        };
        if (200..300).contains(&response.status) {
            return Ok(Ok(response));
        }
        let body = match read_body(&mut response) {
            Ok(body) => body,
            Err(e) => return Ok(Err(send_error(format!("cannot read the response: {e}")))),
        };
        Ok(Err(ApiError::from_response(&response, &body)))
    }
}

fn send_error(message: String) -> ApiError {
    ApiError { message, ..ApiError::default() }
}

/// The final error of an operation.
#[derive(Debug)]
struct OperationError {
    text: String,
    /// The error code of the server, or `""`.
    code: String,
}

impl fmt::Display for OperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for OperationError {}

/// Finds the region of `bucket` by an anonymous request. `None` if the server doesn't tell it.
pub(super) fn get_bucket_region(http: &HttpClient, endpoint: &Endpoint) -> Result<Option<String>> {
    let mut attempt = 1;
    loop {
        let request = Request::from_url("HEAD", endpoint.url("", "")?);
        let e = match http.send(request) {
            Ok(response) => {
                let region = response.headers.value("X-Amz-Bucket-Region");
                if !region.is_empty() {
                    return Ok(Some(region.to_owned()));
                }
                match response.status {
                    200..300 => return Ok(None),
                    404 => bail!("bucket not found"),
                    _ => ApiError::from_response(&response, b""),
                }
            }
            Err(e) if is_retryable_send_error(&e) => send_error(format!("{e:#}")),
            Err(e) => return Err(e),
        };
        if attempt >= MAX_ATTEMPTS || !e.code.is_empty() && !e.is_retryable() {
            return Err(e).context("operation error S3: HeadBucket");
        }
        http.ctx.sleep(backoff(attempt, Duration::from_secs(1)))?;
        attempt += 1;
    }
}
