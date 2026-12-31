//! The part of `github.com/influxdata/influxdb/client/v2` which vmctl uses.
use std::fmt;
use std::io::{self, BufReader, Read};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_http::client::{Client, Proxy, Request, Response as HttpResponse, Transport};
use esm_http::tls::TlsConfig;
use esm_http::url::Url;
use esm_runtime::gofmt::quote;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;

use crate::json::null_to_default;
use crate::secrets::Masker;

const USER_AGENT: &str = "InfluxDBClient";

#[derive(Clone, Default)]
pub struct HttpClient {
    client: Client,
    url: Option<Url>,
    username: String,
    password: String,
    pub masker: Masker,
}

/// A query to send to the server.
#[derive(Clone, Debug)]
pub struct Query {
    pub command: String,
    pub database: String,
    pub retention_policy: String,
    /// The response has a single chunk if it is 0.
    pub chunk_size: i64,
}

impl fmt::Display for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Query { command, database, retention_policy, .. } = self;
        write!(f, "command: {}; database: {}; retention: {}", quote(command), quote(database), quote(retention_policy))
    }
}

/// The results of the statements of a query.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Response {
    #[serde(deserialize_with = "null_to_default")]
    results: Vec<QueryResult>,
    #[serde(deserialize_with = "null_to_default")]
    error: String,
}

/// The result set returned from a single statement.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct QueryResult {
    #[serde(deserialize_with = "null_to_default")]
    pub series: Vec<Row>,
    #[serde(deserialize_with = "null_to_default")]
    pub error: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Row {
    #[serde(deserialize_with = "null_to_default")]
    pub name: String,
    #[serde(deserialize_with = "null_to_default")]
    pub columns: Vec<String>,
    #[serde(deserialize_with = "null_to_default")]
    pub values: Vec<Vec<Value>>,
}

impl Response {
    /// Returns the results, or the first error of any statement.
    pub fn into_results(self) -> Result<Vec<QueryResult>> {
        let errors = std::iter::once(&self.error).chain(self.results.iter().map(|r| &r.error));
        match errors.into_iter().find(|e| !e.is_empty()) {
            Some(e) => Err(anyhow!(e.clone())),
            None => Ok(self.results),
        }
    }
}

impl HttpClient {
    pub fn new(addr: &str, username: &str, password: &str, tls: Arc<TlsConfig>) -> Result<HttpClient> {
        let url = Url::parse(addr)?;
        if url.scheme != "http" && url.scheme != "https" {
            bail!("Unsupported protocol scheme: {}, your address must start with http:// or https://", url.scheme);
        }
        let mut transport = Transport::default();
        transport.tls = tls;
        transport.proxy = Proxy::None;
        Ok(HttpClient {
            client: Client::new(Arc::new(transport)),
            url: Some(url),
            username: username.to_owned(),
            password: password.to_owned(),
            masker: Masker::new(addr, username, password, "", ""),
        })
    }

    fn new_request(&self, method: &str, path: &str, params: &[(&str, &str)]) -> Result<Request> {
        let mut url = self.url.clone().context("the client isn't initialized")?;
        let joined = esm_backup::join(&url.escaped_path(), path);
        url.set_path(&format!("/{}", joined.trim_start_matches('/')))?;
        let mut query = url.query();
        params.iter().for_each(|(name, value)| query.set(name, value));
        url.raw_query = query.encode();
        let mut request = Request::from_url(method, url);
        request.headers.set("User-Agent", USER_AGENT);
        if !self.username.is_empty() {
            request.set_basic_auth(&self.username, &self.password);
        }
        Ok(request)
    }

    /// Checks to see if the server is up.
    pub fn ping(&self) -> Result<()> {
        let response = self.client.send(self.new_request("GET", "ping", &[("wait_for_leader", "1s")])?)?;
        let status = response.status;
        let body = response.bytes()?;
        if status != 204 {
            bail!("{}", self.masker.mask(&body));
        }
        Ok(())
    }

    fn send_query(&self, q: &Query, is_chunked: bool) -> Result<HttpResponse> {
        let chunk_size = q.chunk_size.to_string();
        // Go marshals the missing parameters of the query to `null`.
        let mut params = vec![("q", &*q.command), ("db", &q.database), ("params", "null")];
        if !q.retention_policy.is_empty() {
            params.push(("rp", &q.retention_policy));
        }
        if is_chunked {
            params.push(("chunked", "true"));
            if q.chunk_size > 0 {
                params.push(("chunk_size", &chunk_size));
            }
        }
        let mut request = self.new_request("POST", "query", &params)?;
        request.headers.set("Content-Type", "");
        self.check_response(self.client.send(request)?)
    }

    /// Rejects responses which aren't from InfluxDB.
    fn check_response(&self, response: HttpResponse) -> Result<HttpResponse> {
        let status = response.status;
        let read_body = |body: &mut dyn Read| {
            let mut data = Vec::new();
            let is_ok = body.read_to_end(&mut data).is_ok();
            (is_ok && !data.is_empty()).then(|| quote(&self.masker.mask(&data)))
        };
        let HttpResponse { headers, mut body, .. } = response;
        if headers.value("X-Influxdb-Version").is_empty() && status >= 500 {
            match read_body(&mut body) {
                None => bail!("received status code {status} from downstream server"),
                Some(body) => {
                    bail!("received status code {status} from downstream server, with response body: {body}")
                }
            }
        }
        let content_type = headers.value("Content-Type").split(';').next().unwrap_or_default().trim();
        let content_type = content_type.to_ascii_lowercase();
        if content_type != "application/json" {
            // The beginning of the body helps to identify the server, which may send a large file.
            match read_body(&mut body.take(1024)) {
                None => bail!("expected json response, got empty body, with status: {status}"),
                Some(body) => bail!(
                    "expected json response, got {}, with status: {status} and response body: {body}",
                    quote(&content_type)
                ),
            }
        }
        Ok(HttpResponse { status, headers, content_length: None, body })
    }

    /// Sends a command to the server and returns the results.
    pub fn query(&self, q: &Query) -> Result<Vec<QueryResult>> {
        let response = self.send_query(q, false).context("query error")?;
        let status = response.status;
        let body: Response = crate::json::decode_first(response.body)
            .map_err(|e| self.masker.mask_error(e))
            .map_err(|e| anyhow!("query error: unable to decode json: received status code {status} err: {e}"))?;
        let results = body.into_results().map_err(|e| self.masker.mask_error(e)).context("response error")?;
        if status != 200 {
            bail!("query error: received status code {status} from server");
        }
        Ok(results)
    }

    /// Sends a command to the server, which returns the response in chunks.
    pub fn query_as_chunk(&self, q: &Query) -> Result<ChunkedReader> {
        Ok(ChunkedReader::new(self.send_query(q, true)?.body, self.masker.clone()))
    }
}

/// Keeps what was read.
struct TeeReader {
    r: Box<dyn Read + Send>,
    seen: Arc<Mutex<Vec<u8>>>,
}

impl Read for TeeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(buf)?;
        self.seen.lock().extend_from_slice(&buf[..n]);
        Ok(n)
    }
}

/// Reads the chunks of a response.
pub struct ChunkedReader {
    r: BufReader<TeeReader>,
    /// What was read since the last chunk, for the case that it isn't JSON.
    seen: Arc<Mutex<Vec<u8>>>,
    pub masker: Masker,
}

impl ChunkedReader {
    pub fn new(body: Box<dyn Read + Send>, masker: Masker) -> ChunkedReader {
        let seen = Arc::new(Mutex::new(Vec::new()));
        ChunkedReader { r: BufReader::new(TeeReader { r: body, seen: Arc::clone(&seen) }), seen, masker }
    }

    /// Returns `None` at the end.
    pub fn next_response(&mut self) -> Result<Option<Response>> {
        let mut responses = serde_json::Deserializer::from_reader(&mut self.r).into_iter::<Response>();
        match responses.next() {
            None => Ok(None),
            Some(Ok(response)) => {
                self.seen.lock().clear();
                Ok(Some(response))
            }
            Some(Err(_)) => {
                // This probably means the server crashed and sent a last-ditch error message to us. Read the whole of it.
                let _ = io::copy(&mut self.r, &mut io::sink());
                let text = self.masker.mask(&self.seen.lock());
                Err(anyhow!(text.trim().to_owned()))
            }
        }
    }
}
