//! A client which writes every series at once, for vmalert-tool.
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use esm_encoding::zstd;
use esm_http::client::{Client as Http, Request, Transport};
use esm_http::httputil::check_url;
use esm_runtime::gofmt::Quoted;

use super::flags::*;
use super::{RemoteWriter, TimeSeries, marshal};
use crate::esmalertutil::{client_flags, join_path};

pub struct DebugClient {
    addr: String,
    http: Http,
}

pub(super) fn new_transport(addr: &str) -> Result<Transport> {
    check_url(addr).context("invalid -remoteWrite.url")?;
    let mut transport = client_flags!("remoteWrite").new_transport(addr, "vmalert_remotewrite_debug")?;
    transport.idle_conn_timeout = IDLE_CONNECTION_TIMEOUT.get();
    // Every series has its own request, so the two idle connections of the default transport are too few.
    transport.max_idle_conns_per_host = usize::try_from(MAX_IDLE_CONNECTIONS.get()).unwrap_or(0);
    transport.max_idle_conns = transport.max_idle_conns.max(transport.max_idle_conns_per_host);
    Ok(transport)
}

impl DebugClient {
    /// `None` without `-remoteWrite.url`.
    pub fn new() -> Result<Option<DebugClient>> {
        let addr = ADDR.get();
        if addr.is_empty() { Ok(None) } else { Self::with_addr(&addr).map(Some) }
    }

    /// A client for the given URL instead of `-remoteWrite.url`.
    pub fn with_addr(addr: &str) -> Result<DebugClient> {
        let transport = Arc::new(new_transport(addr)?);
        let http = Http { timeout: Some(SEND_TIMEOUT.get()), ..Http::new(transport) };
        Ok(DebugClient { addr: addr.strip_suffix('/').unwrap_or(addr).to_owned(), http })
    }
}

impl RemoteWriter for DebugClient {
    fn push(&self, s: TimeSeries) -> Result<()> {
        let data = marshal(&[s]);
        let mut compressed = Vec::new();
        zstd::compress_level(&mut compressed, &data, 0);
        let len = compressed.len();
        let mut req =
            Request::new("POST", &self.addr).context("failed to create new HTTP request")?.with_body(compressed);
        req.headers.set("Content-Encoding", "zstd");
        req.headers.set("Content-Type", "application/x-protobuf");
        req.headers.set("X-VictoriaMetrics-Remote-Write-Version", "1");
        if !DISABLE_PATH_APPEND.get() {
            req.url.path = join_path(&[&req.url.path, "/api/v1/write"]);
        }
        let url = req.url.redacted();
        let resp = self
            .http
            .send(req)
            .with_context(|| format!("error while sending request to {url}; Data len {}({len})", data.len()))?;
        let status = resp.status;
        let body = resp.bytes().unwrap_or_default();
        if status / 100 != 2 {
            let body = String::from_utf8_lossy(&body);
            bail!("unexpected response code {status} for {url}. Response body {}", Quoted(&body));
        }
        Ok(())
    }

    fn close(&self) -> Result<()> {
        Ok(())
    }
}
