//! `lib/proxy`: proxy URLs and dialing through HTTP and SOCKS5 proxies.
mod dial;

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use vm_runtime::redact;

pub(crate) use dial::{http_connect, proxy_from_environment, socks5_handshake};

use crate::client::Request;
use crate::netutil::{self, BoxStream, DialError, DialFunc, Stream, split_host_port};
use crate::promauth::Config;
use crate::url::Url;

const VALID_SCHEMES: [&str; 4] = ["http", "https", "socks5", "tls+socks5"];

/// A `proxy_url` setting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProxyUrl {
    pub url: Option<Url>,
}

impl std::fmt::Display for ProxyUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Unlike Go, never with the password: this ends up in logs and marshaled configs.
        self.url.as_ref().map_or(Ok(()), |u| f.write_str(&u.redacted()))
    }
}

impl std::str::FromStr for ProxyUrl {
    type Err = anyhow::Error;

    /// Parses a config value, accepting only the supported schemes.
    fn from_str(s: &str) -> Result<Self> {
        let shown = redact::url(s);
        let url = Url::parse(s).map_err(|e| anyhow!("cannot parse proxy_url={shown:?} as *url.URL: {e}"))?;
        if !VALID_SCHEMES.contains(&url.scheme.as_str()) {
            bail!(
                "cannot parse proxy_url={shown:?} unsupported scheme format={:?}, valid schemes: [{}]",
                url.scheme,
                VALID_SCHEMES.join(" ")
            );
        }
        Ok(ProxyUrl { url: Some(url) })
    }
}

fn add_missing_port(addr: &str, is_tls: bool) -> String {
    if addr.contains(':') {
        return addr.to_owned();
    }
    format!("{addr}:{}", if is_tls { "443" } else { "80" })
}

impl ProxyUrl {
    pub fn is_http_or_https(&self) -> bool {
        self.url.as_ref().is_some_and(|u| u.scheme == "http" || u.scheme == "https")
    }

    /// Adds the proxy authorization and the headers of `ac` to a request sent through the proxy.
    pub fn set_headers(&self, ac: Option<&Config>, request: &mut Request) -> Result<()> {
        let auth = self.auth_header(ac).context("cannot obtain Proxy-Authorization headers")?;
        if !auth.is_empty() {
            request.headers.set("Proxy-Authorization", &auth);
        }
        match ac {
            Some(ac) => ac.set_headers(request, false),
            None => Ok(()),
        }
    }

    /// The `Proxy-Authorization` value; credentials in the URL take priority.
    pub fn auth_header(&self, ac: Option<&Config>) -> Result<String> {
        let header = ac.map_or_else(|| Ok(String::new()), Config::get_auth_header)?;
        match self.url.as_ref().and_then(|u| u.user.as_ref()) {
            Some(user) if !user.username.is_empty() => Ok(format!("Basic {}", STANDARD.encode(user.to_string()))),
            _ => Ok(header),
        }
    }

    /// Returns a dialer connecting through the proxy: with `CONNECT` for http and https
    /// proxies, else with SOCKS5. `ac` supplies the TLS settings, headers and auth.
    pub fn new_dial_func(&self, ac: Option<Arc<Config>>) -> Result<DialFunc> {
        let Some(url) = self.url.clone() else { bail!("missing proxy_url") };
        if !VALID_SCHEMES.contains(&url.scheme.as_str()) {
            bail!(
                "unknown scheme={:?} for proxy_url={:?}, must be in [{}]",
                url.scheme,
                url.redacted(),
                VALID_SCHEMES.join(" ")
            );
        }
        let is_tls = url.scheme == "https" || url.scheme == "tls+socks5";
        let proxy_addr = add_missing_port(&url.host, is_tls);
        let tls = if is_tls {
            let config = match &ac {
                Some(ac) => ac.get_tls_config().context("cannot initialize tls config")?,
                None => Arc::default(),
            };
            Some(config)
        } else {
            None
        };
        let server_name = split_host_port(&proxy_addr).map_or_else(|_| proxy_addr.clone(), |(host, _)| host.to_owned());
        let this = self.clone();
        Ok(Arc::new(move |addr, timeout| {
            let error = |msg: String| DialError {
                network: netutil::tcp_network(),
                addr: Some(addr.to_owned()),
                source: std::io::Error::other(msg),
            };
            let redacted = url.redacted();
            let mut conn: BoxStream = netutil::dial_maybe_srv(&proxy_addr, timeout)
                .map_err(|e| error(format!("cannot connect to proxy {redacted:?}: {e}")))?;
            conn.set_read_timeout(Some(timeout)).map_err(|e| error(e.to_string()))?;
            conn.set_write_timeout(Some(timeout)).map_err(|e| error(e.to_string()))?;
            if let Some(tls) = &tls {
                let mut secured = tls.connect(conn, &server_name).map_err(|e| error(e.to_string()))?;
                // The dial timeout bounds the handshake as a whole.
                secured.handshake(Instant::now() + timeout).map_err(|e| error(e.to_string()))?;
                secured.set_read_timeout(Some(timeout)).map_err(|e| error(e.to_string()))?;
                secured.set_write_timeout(Some(timeout)).map_err(|e| error(e.to_string()))?;
                conn = Box::new(secured);
            }
            if url.scheme.ends_with("socks5") {
                socks5_handshake(&mut conn, url.user.as_ref(), addr)
                    .map_err(|e| error(format!("cannot connect to proxy {redacted:?}: {e:#}")))?;
            } else {
                let mut headers = ac.as_ref().map_or_else(Default::default, |ac| ac.http_headers_no_auth());
                let auth = this
                    .auth_header(ac.as_deref())
                    .map_err(|e| error(format!("cannot obtain Proxy-Authorization header: {e:#}")))?;
                if !auth.is_empty() {
                    headers.add("Proxy-Authorization", &auth);
                }
                http_connect(&mut conn, addr, &headers)
                    .map_err(|e| error(format!("error when sending CONNECT request to proxy {redacted:?}: {e:#}")))?;
            }
            conn.set_read_timeout(None).map_err(|e| error(e.to_string()))?;
            conn.set_write_timeout(None).map_err(|e| error(e.to_string()))?;
            Ok(conn)
        }))
    }
}

#[cfg(test)]
mod tests;
