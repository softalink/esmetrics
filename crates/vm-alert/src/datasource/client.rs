//! The HTTP client for the supported kinds of datasources.
use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use vm_gotemplate::time::{Duration as GoDuration, Time};
use vm_http::client::{Client as Http, Request, Response};
use vm_http::httpserver::with_status_code;
use vm_http::netutil::is_trivial_network_error;
use vm_http::promauth::Config as AuthConfig;
use vm_http::url::Values;
use vm_runtime::gofmt::{Quoted, format_duration};
use vm_runtime::{infof, panicf, redact};
use vm_util::contextutil::Context;

use super::client_graphite as graphite;
use super::client_prom::{parse_instant_response, parse_range_response};
use super::client_vlogs::{parse_vlogs_instant_response, parse_vlogs_range_response};
use super::flags::{QUERY_STEP, QUERY_TIMEOUT};
use super::{Querier, QuerierBuilder, QuerierParams, QueryResult};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum DatasourceType {
    #[default]
    Prometheus,
    Graphite,
    VLogs,
}

impl DatasourceType {
    /// The config parser accepts only the known types.
    fn parse(s: &str) -> DatasourceType {
        match s {
            "prometheus" => DatasourceType::Prometheus,
            "graphite" => DatasourceType::Graphite,
            "vlogs" => DatasourceType::VLogs,
            _ => panicf!("BUG: unknown datasource type {}", Quoted(s)),
        }
    }
}

/// Reads data from a datasource. Its clones share the HTTP client.
#[derive(Clone, Default)]
pub struct Client {
    pub(super) http: Http,
    pub(super) auth_cfg: Option<Arc<AuthConfig>>,
    pub(super) datasource_url: String,
    pub(super) append_type_prefix: bool,
    pub(super) query_step: Duration,
    pub(super) data_source_type: DatasourceType,
    pub(super) apply_interval_as_time_filter: bool,
    /// Sets the `step` param, or the time filter of LogsQL expressions.
    pub(super) evaluation_interval: Duration,
    /// Parameters of every request.
    pub(super) extra_params: Values,
    pub(super) extra_headers: Vec<(String, String)>,
    /// Logs every request.
    pub(super) debug: bool,
}

/// Go's `int(d.Seconds())` with the unit. Seconds are understood by all the versions of Prometheus.
pub(super) fn step(d: Duration) -> String {
    format!("{}s", d.as_secs())
}

pub(super) fn go_duration(d: Duration) -> GoDuration {
    GoDuration(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// Adds the params to `q`, replacing those with the same names. A name may have several values.
pub(super) fn add_params(q: &mut Values, params: &Values) {
    for (k, _) in params.iter() {
        q.del(k);
    }
    for (k, v) in params.iter() {
        q.add(k, v);
    }
}

/// The text of Go for truncated JSON.
pub(super) fn json_error(e: &serde_json::Error) -> String {
    if e.is_eof() { "unexpected end of JSON input".to_owned() } else { e.to_string() }
}

/// Decodes the first JSON value of the body, like Go's `json.Decoder`.
pub(super) fn decode_first_json<T: serde::de::DeserializeOwned>(body: &mut dyn Read) -> Result<T> {
    let mut data = Vec::new();
    body.read_to_end(&mut data)?;
    let mut values = serde_json::Deserializer::from_slice(&data).into_iter();
    values.next().unwrap_or_else(|| serde_json::from_str("")).map_err(|e| anyhow!("{}", json_error(&e)))
}

/// Whether something between the client and the datasource may have closed the connection.
fn is_closed_connection(e: &anyhow::Error) -> bool {
    let is_eof = e.chain().any(|c| {
        let kind = c.downcast_ref::<io::Error>().map(io::Error::kind);
        kind == Some(io::ErrorKind::UnexpectedEof) || c.to_string() == "unexpected EOF"
    });
    is_eof || is_trivial_network_error(&format_args!("{e:#}"))
}

impl Client {
    /// `NewPrometheusClient`.
    pub fn new_prometheus(
        base_url: &str,
        auth_cfg: Option<Arc<AuthConfig>>,
        append_type_prefix: bool,
        http: Http,
    ) -> Client {
        Client {
            http,
            auth_cfg,
            datasource_url: base_url.strip_suffix('/').unwrap_or(base_url).to_owned(),
            append_type_prefix,
            query_step: QUERY_STEP.get(),
            ..Client::default()
        }
    }

    /// Changes the settings which are given.
    #[must_use]
    pub(super) fn apply_params(mut self, params: QuerierParams) -> Client {
        if !params.data_source_type.is_empty() {
            self.data_source_type = DatasourceType::parse(&params.data_source_type);
        }
        self.evaluation_interval = params.evaluation_interval;
        if !params.query_step.is_zero() {
            self.query_step = params.query_step;
        }
        self.apply_interval_as_time_filter = params.apply_interval_as_time_filter;
        add_params(&mut self.extra_params, &params.query_params);
        self.extra_headers.extend(params.headers);
        self.debug = params.debug;
        self
    }

    fn do_query(
        &self,
        new_request: &dyn Fn() -> Result<Request>,
        parse: fn(&mut dyn Read) -> Result<QueryResult>,
    ) -> Result<(QueryResult, Request)> {
        let mut req = new_request()?;
        let mut resp = match self.send(&req) {
            Err(e) if is_closed_connection(&e) => {
                req = new_request().context("second attempt")?;
                self.send(&req).context("second attempt")?
            }
            resp => resp?,
        };
        let result = parse(&mut resp.body)
            .with_context(|| format!("error parsing response from {}", Quoted(&req.url.redacted())))?;
        Ok((result, req))
    }

    /// Sends the request. The response has the status 200.
    fn send(&self, req: &Request) -> Result<Response> {
        // Go shows the credentials with -datasource.showURL, while they are always hidden here.
        let url = req.url.redacted();
        if self.debug {
            infof!("DEBUG datasource request: executing {} request with params {}", req.method, Quoted(&url));
        }
        let resp = self.http.send(req.clone()).with_context(|| format!("error getting response from {url}"))?;
        if resp.status != 200 {
            let status = resp.status;
            let body = resp.bytes().unwrap_or_default();
            let body = String::from_utf8_lossy(&body);
            let err = anyhow!("unexpected response code {status} for {url}. Response body {body}");
            return Err(with_status_code(err, status));
        }
        Ok(resp)
    }

    pub(super) fn new_query_range_request(
        &self,
        ctx: &Context,
        query: &str,
        start: Time,
        end: Time,
    ) -> Result<Request> {
        let mut req = self.new_request(ctx).with_context(|| {
            format!("cannot create query_range request to datasource {}", Quoted(&redact::url(&self.datasource_url)))
        })?;
        match self.data_source_type {
            DatasourceType::Prometheus => self.set_prometheus_range_req_params(&mut req, query, start, end),
            DatasourceType::VLogs => self.set_vlogs_range_req_params(&mut req, query, start, end),
            DatasourceType::Graphite => bail!("range queries aren't supported by graphite"),
        }
        Ok(req)
    }

    pub(super) fn new_query_request(&self, ctx: &Context, query: &str, ts: Time) -> Result<Request> {
        let mut req = self.new_request(ctx).with_context(|| {
            format!("cannot create query request to datasource {}", Quoted(&redact::url(&self.datasource_url)))
        })?;
        match self.data_source_type {
            DatasourceType::Prometheus => self.set_prometheus_instant_req_params(&mut req, query, ts),
            DatasourceType::Graphite => self.set_graphite_req_params(&mut req, query),
            DatasourceType::VLogs => self.set_vlogs_instant_req_params(&mut req, query, ts),
        }
        Ok(req)
    }

    pub(super) fn new_request(&self, ctx: &Context) -> Result<Request> {
        let mut req = Request::new("POST", &self.datasource_url)?;
        req.context = Some(ctx.clone());
        req.headers.set("Content-Type", "application/json");
        if let Some(auth) = &self.auth_cfg {
            auth.set_headers(&mut req, true)?;
        }
        for (name, value) in &self.extra_headers {
            req.headers.set(name, value);
        }
        Ok(req)
    }

    /// Sets the query string to `q` with the query and the extra params.
    pub(super) fn set_req_params(&self, r: &mut Request, mut q: Values, query: &str) {
        add_params(&mut q, &self.extra_params);
        q.set("query", query);
        r.url.raw_query = q.encode();
    }
}

/// Runs `f` with the deadline after `timeout`, if there is one. An error past it gets a hint.
fn with_timeout<T>(timeout: Duration, f: impl FnOnce(Option<Instant>) -> Result<T>) -> Result<T> {
    let deadline = (!timeout.is_zero()).then(|| Instant::now() + timeout);
    f(deadline).map_err(|e| {
        if deadline.is_none_or(|d| Instant::now() < d) {
            return e;
        }
        let timeout = format_duration(timeout);
        e.context(format!("request timed out after {timeout}; consider increasing -datasource.queryTimeout"))
    })
}

impl Querier for Client {
    fn query(&self, ctx: &Context, query: &str, ts: Time) -> Result<(QueryResult, Request)> {
        let parse = match self.data_source_type {
            DatasourceType::Prometheus => parse_instant_response,
            DatasourceType::Graphite => graphite::parse_response,
            DatasourceType::VLogs => parse_vlogs_instant_response,
        };
        // A stalled request must not block the evaluation of the group forever, so the evaluation interval is the
        // default timeout. See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11940
        let timeout = Some(QUERY_TIMEOUT.get()).filter(|t| !t.is_zero()).unwrap_or(self.evaluation_interval);
        with_timeout(timeout, |deadline| {
            let new_request = || Ok(Request { deadline, ..self.new_query_request(ctx, query, ts)? });
            self.do_query(&new_request, parse)
        })
    }

    fn query_range(&self, ctx: &Context, query: &str, start: Time, end: Time) -> Result<QueryResult> {
        let parse = match self.data_source_type {
            DatasourceType::Prometheus => parse_range_response,
            DatasourceType::Graphite => bail!("\"graphite\" is not supported for QueryRange"),
            DatasourceType::VLogs if !self.apply_interval_as_time_filter => bail!(
                "range query is not supported for LogsQL expression {} because it contains time filter. Remove time filter from the expression and try again",
                Quoted(query)
            ),
            DatasourceType::VLogs => parse_vlogs_range_response,
        };
        if start.is_zero() {
            bail!("start param is missing");
        }
        if end.is_zero() {
            bail!("end param is missing");
        }
        with_timeout(QUERY_TIMEOUT.get(), |deadline| {
            let new_request = || Ok(Request { deadline, ..self.new_query_range_request(ctx, query, start, end)? });
            Ok(self.do_query(&new_request, parse)?.0)
        })
    }
}

impl QuerierBuilder for Client {
    fn build_with_params(&self, params: QuerierParams) -> Arc<dyn Querier> {
        Arc::new(self.clone().apply_params(params))
    }
}
