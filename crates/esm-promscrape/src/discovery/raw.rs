//! An HTTP client for the APIs which need more than [`crate::discoveryutil::Client`], such
//! as the token endpoints of the clouds. [`RawClient::stop`] interrupts its requests.
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::client::{Client as Http, Proxy, Request, RoundTripper};
use esm_http::headers::Headers;
use esm_http::httputil::new_transport;
use esm_http::netutil::new_stat_dial_func;
use esm_http::promauth::Config as AuthConfig;
use esm_http::url::Url;
use parking_lot::Mutex;

use crate::discoveryutil::{Sockets, dial_func};
use crate::redact::{redact_text, redact_url};

pub(crate) struct RawClient {
    client: Http,
    sockets: Arc<Mutex<Sockets>>,
}

pub(crate) struct RawResponse {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

impl RawClient {
    pub fn new(metrics_prefix: &str, auth: Option<&AuthConfig>, proxy: Option<Url>, timeout: Duration) -> RawClient {
        let sockets = Arc::new(Mutex::new(Sockets::default()));
        let mut transport = new_transport(metrics_prefix);
        transport.dial = new_stat_dial_func(metrics_prefix, dial_func(None, Arc::clone(&sockets)));
        if let Some(url) = proxy {
            transport.proxy = Proxy::Url(url);
        }
        let transport: Arc<dyn RoundTripper> = match auth {
            Some(ac) => ac.new_round_tripper(transport),
            None => Arc::new(transport),
        };
        let mut client = Http::new(transport);
        client.timeout = Some(timeout);
        RawClient { client, sockets }
    }

    /// Sends `request` and reads the whole response; any status is returned. The errors
    /// don't show the credentials of the URL.
    pub fn send(&self, request: Request) -> Result<RawResponse> {
        let url = request.url.to_string();
        let redacted = request.url.redacted();
        let shown = redact_url(&url);
        let hide = |e: String| redact_text(&e.replace(&url, &shown).replace(&redacted, &shown));
        let mut resp = self.client.send(request).map_err(|e| anyhow!("{}", hide(format!("{e:#}"))))?;
        let mut body = Vec::new();
        if let Err(e) = resp.body.read_to_end(&mut body) {
            bail!("cannot read response from {shown:?}: {}", hide(e.to_string()));
        }
        Ok(RawResponse { status: resp.status, headers: resp.headers, body })
    }

    pub fn stop(&self) {
        Sockets::stop(&self.sockets);
    }
}
