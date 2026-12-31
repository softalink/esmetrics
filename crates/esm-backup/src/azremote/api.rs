//! Requests of the Blob service with their errors and retries.
use std::fmt;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::awsapi::xml;
use esm_http::client::{Request, Response};
use esm_http::httpserver::status_text;
use esm_http::url::{Url, path_escape};
use esm_runtime::{clock, infof};

use super::auth::{DefaultCredential, Env, SharedKey, format_http_date};
use crate::context::Canceled;
use crate::net::{HttpClient, is_retryable_send_error, read_body};

/// The version of the API used by the SDK for Go.
const API_VERSION: &str = "2026-12-06";
const MAX_RETRIES: u32 = 10;
/// In units of the backoff, which has four seconds.
const MAX_RETRY_DELAY: u32 = 30;
/// The storage may ask for a longer pause, but then the request fails.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);
/// The longest response shown in errors.
const MAX_SHOWN_BODY: usize = 4096;
const SEPARATOR: &str = "--------------------------------------------------------------------------------";
const CREDENTIALS_DOCS: &str =
    "https://docs.victoriametrics.com/victoriametrics/vmbackup/#providing-credentials-via-env-variables";

enum Auth {
    SharedKey(SharedKey),
    Token(DefaultCredential),
    /// The URL has a shared access signature.
    None,
}

/// A client for one container.
pub(super) struct Api {
    pub http: HttpClient,
    /// The service with the shared access signature, if there is one.
    service: Url,
    container: String,
    auth: Auth,
    /// Four seconds, except of tests.
    pub backoff_unit: Duration,
}

/// An unsuccessful response.
#[derive(Debug)]
pub(super) struct ResponseError {
    pub code: String,
    text: String,
}

impl fmt::Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for ResponseError {}

impl ResponseError {
    /// The text is that of the SDK. It has no query string, as there may be a signature.
    fn new(request: &Request, response: &Response, body: &[u8]) -> ResponseError {
        let mut code = response.headers.value("x-ms-error-code").to_owned();
        if code.is_empty() {
            code = xml::parse(body).map_or(String::new(), |root| root.text_at(&["Code"]).to_owned());
        }
        let (url, status) = (&request.url, response.status);
        let shown = String::from_utf8_lossy(body);
        let shown = match shown.trim_start_matches('\u{feff}') {
            "" => "Response contained no body".to_owned(),
            // The storage may reflect the signature in the details of failed authentications and of invalid
            // parameters and headers.
            s if s.len() > MAX_SHOWN_BODY
                || ["ErrorDetail", "ParameterValue", "sig="].iter().any(|p| s.contains(p)) =>
            {
                format!("Response body: {} bytes", s.len())
            }
            s => s.to_owned(),
        };
        let shown_code =
            if code.is_empty() { "ERROR CODE UNAVAILABLE".to_owned() } else { format!("ERROR CODE: {code}") };
        let text = format!(
            "{} {}://{}{}\n{SEPARATOR}\nRESPONSE {status}: {status} {}\n{shown_code}\n{SEPARATOR}\n{shown}\n{SEPARATOR}\n",
            request.method,
            url.scheme,
            url.host,
            url.escaped_path(),
            status_text(status)
        );
        ResponseError { code, text }
    }
}

/// The settings of a connection string: the URL of the service with the name and the key of the account.
fn parse_connection_string(s: &str) -> Result<(String, Option<(&str, &str)>)> {
    let mut parts = std::collections::HashMap::new();
    for part in s.trim_end_matches(';').split(';') {
        let Some((name, value)) = part.split_once('=') else {
            bail!(
                "connection string is either blank or malformed. The expected connection string should contain key value pairs separated by semicolons. For example 'DefaultEndpointsProtocol=https;AccountName=<accountName>;AccountKey=<accountKey>;EndpointSuffix=core.windows.net'"
            );
        };
        parts.insert(name, value);
    }
    let get = |name: &str| parts.get(name).copied();
    let account = get("AccountName");
    let mut url = match (get("BlobEndpoint"), account) {
        (Some(url), _) => url.to_owned(),
        (None, Some(account)) => {
            let protocol = get("DefaultEndpointsProtocol").unwrap_or("https");
            format!("{protocol}://{account}.blob.{}", get("EndpointSuffix").unwrap_or("core.windows.net"))
        }
        (None, None) => bail!("connection string needs either AccountName or BlobEndpoint"),
    };
    if !url.ends_with('/') {
        url.push('/');
    }
    match (account, get("AccountKey"), get("SharedAccessSignature")) {
        (Some(account), Some(key), _) if !account.is_empty() && !key.is_empty() => Ok((url, Some((account, key)))),
        (Some(_), Some(_), _) => Ok((url, None)),
        (_, _, Some(signature)) => Ok((format!("{url}?{signature}"), None)),
        _ => bail!("connection string needs either AccountKey or SharedAccessSignature"),
    }
}

fn service_url(account: &str, env: Env<'_>) -> String {
    let domain = env("AZURE_STORAGE_DOMAIN").inspect(|domain| {
        infof!("overriding default Azure blob domain with AZURE_STORAGE_DOMAIN={:?}", domain);
    });
    format!("https://{account}.{}/", domain.as_deref().unwrap_or("blob.core.windows.net"))
}

/// Chooses the credentials. Returns the URL of the service with them.
fn new_auth(http: &HttpClient, env: Env<'_>) -> Result<(String, Auth)> {
    if let Some(s) = env("AZURE_STORAGE_ACCOUNT_CONNECTION_STRING") {
        infof!(
            "creating AZBlob service client from connection string defined at AZURE_STORAGE_ACCOUNT_CONNECTION_STRING"
        );
        let (url, account) = parse_connection_string(&s)?;
        let auth = match account {
            Some((account, key)) => Auth::SharedKey(SharedKey::new(account, key)?),
            None => Auth::None,
        };
        return Ok((url, auth));
    }
    let account_name = |set: &str| {
        env("AZURE_STORAGE_ACCOUNT_NAME").with_context(|| {
            format!("missing AZURE_STORAGE_ACCOUNT_NAME environment variable when {set} is set; see {CREDENTIALS_DOCS}")
        })
    };
    if let Some(key) = env("AZURE_STORAGE_ACCOUNT_KEY") {
        infof!("creating AZBlob service client from account name and key");
        let account = account_name("AZURE_STORAGE_ACCOUNT_KEY")?;
        let key = SharedKey::new(&account, &key).context("failed to create Shared Key credentials")?;
        return Ok((service_url(&account, env), Auth::SharedKey(key)));
    }
    if env("AZURE_USE_DEFAULT_CREDENTIAL").as_deref() == Some("true") {
        infof!("creating AZBlob service client from default credentials");
        let creds = DefaultCredential::new(http.clone(), env).context("failed to create default Azure credentials")?;
        let account = account_name("AZURE_USE_DEFAULT_CREDENTIAL=true")?;
        return Ok((service_url(&account, env), Auth::Token(creds)));
    }
    bail!("failed to detect credentials for AZBlob; ensure that one of the options listed at {CREDENTIALS_DOCS} is set")
}

impl Api {
    pub fn new(http: HttpClient, container: &str, env: Env<'_>) -> Result<Api> {
        let (url, auth) = new_auth(&http, env)?;
        // The parser quotes the URL in its errors.
        let service = Url::parse(&url).ok().filter(|u| !u.host.is_empty());
        let service = service.ok_or_else(|| anyhow!("cannot parse the URL of the storage account"))?;
        Ok(Api { http, service, container: container.to_owned(), auth, backoff_unit: Duration::from_secs(4) })
    }

    /// The URL of `blob`, or of the container if it is empty, with the encoded query string `query`.
    pub fn url(&self, blob: &str, query: &str) -> Url {
        let mut url = self.service.clone();
        url.force_query = false;
        let mut path = format!("{}/{}", url.escaped_path().trim_end_matches('/'), path_escape(&self.container));
        if !blob.is_empty() {
            path = format!("{path}/{}", path_escape(blob));
        }
        // An escaped path is valid.
        let _ = url.set_path(&path);
        url.raw_query =
            [query, &self.service.raw_query].iter().filter(|q| !q.is_empty()).copied().collect::<Vec<_>>().join("&");
        url
    }

    /// Sends a request with retries and returns the response with one of the `want` statuses, whose body isn't read
    /// yet. As in the SDK, any other status is an error, e.g. 200 with the login page of a proxy.
    pub fn call(
        &self,
        want: &[u16],
        method: &str,
        url: Url,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> Result<Response> {
        let mut request = Request::from_url(method, url);
        for (name, value) in headers {
            request.headers.set(name, value);
        }
        request.headers.set("x-ms-version", API_VERSION);
        request.body = body.map(Into::into);
        let mut attempt = 1;
        loop {
            // The credentials have their own retries, so their errors are final.
            let signed = self.authorize(&request)?;
            let (e, delay) = match self.http.send(signed) {
                Ok(response) if want.contains(&response.status) => return Ok(response),
                Ok(mut response) => {
                    let body = read_body(&mut response).unwrap_or_default();
                    self.http.ctx.check()?;
                    let e = anyhow::Error::from(ResponseError::new(&request, &response, &body));
                    let delay = retry_after(&response);
                    if !matches!(response.status, 408 | 429 | 500 | 502 | 503 | 504)
                        || delay.is_some_and(|d| d > MAX_RETRY_AFTER)
                    {
                        return Err(e);
                    }
                    (e, delay)
                }
                Err(e) if e.is::<Canceled>() || !is_retryable_send_error(&e) => return Err(e),
                Err(e) => (e, None),
            };
            if attempt > MAX_RETRIES {
                return Err(e);
            }
            self.http.ctx.sleep(delay.unwrap_or_else(|| retry_delay(attempt, self.backoff_unit)))?;
            attempt += 1;
        }
    }

    /// Returns `request` with the credentials.
    fn authorize(&self, request: &Request) -> Result<Request> {
        let mut request = request.clone();
        match &self.auth {
            Auth::SharedKey(key) => key.sign(&mut request, clock::now_secs()),
            Auth::Token(creds) => {
                let token = creds.token()?;
                request.headers.set("x-ms-date", &format_http_date(clock::now_secs()));
                request.headers.set("Authorization", &format!("Bearer {token}"));
            }
            Auth::None => {}
        }
        Ok(request)
    }
}

/// The exponential delay before retry `attempt`, which starts from one, with a jitter.
fn retry_delay(attempt: u32, unit: Duration) -> Duration {
    let delay = unit * ((1 << attempt.min(16)) - 1);
    delay.mul_f64(rand::random::<f64>() / 2.0 + 0.8).min(unit * MAX_RETRY_DELAY)
}

/// The delay which the server asks for.
fn retry_after(response: &Response) -> Option<Duration> {
    let get = |name: &str| response.headers.value(name).parse::<u32>().ok().filter(|n| *n > 0);
    let millis = get("retry-after-ms").or_else(|| get("x-ms-retry-after-ms"));
    let delay = millis.map(|n| Duration::from_millis(n.into()));
    delay.or_else(|| get("Retry-After").map(|n| Duration::from_secs(n.into())))
}

#[cfg(test)]
mod tests;
