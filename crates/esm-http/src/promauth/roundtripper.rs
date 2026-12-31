//! A transport following the rotation of the CA and client certificates.
use std::sync::Arc;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use rustls::sign::CertifiedKey;

use super::options::Config;
use crate::client::{Request, Response, RoundTripper, Transport};
use crate::tls::{CertPool, GetClientCertificate, TlsConfig};

impl Config {
    /// Returns a round tripper using the TLS settings of the config on top of `base`.
    pub fn new_round_tripper(&self, base: Transport) -> Arc<dyn RoundTripper> {
        Arc::new(ReloadingTransport {
            base,
            get_tls_config: Arc::clone(&self.get_tls_config),
            get_tls_cert: self.get_tls_cert.clone(),
            current: Mutex::new(None),
        })
    }
}

struct Current {
    root_cas: Option<Arc<CertPool>>,
    cert: Option<Arc<CertifiedKey>>,
    transport: Arc<Transport>,
}

struct ReloadingTransport {
    base: Transport,
    get_tls_config: Arc<dyn Fn() -> Result<Arc<TlsConfig>> + Send + Sync>,
    get_tls_cert: Option<GetClientCertificate>,
    current: Mutex<Option<Current>>,
}

/// The certificate the key belongs to.
fn leaf(key: &Option<Arc<CertifiedKey>>) -> Option<&[u8]> {
    key.as_ref().and_then(|k| k.cert.first()).map(|c| c.as_ref())
}

impl ReloadingTransport {
    fn transport(&self) -> Result<Arc<Transport>> {
        let tls = (self.get_tls_config)().context("cannot initialize TLS config")?;
        let cert = match &self.get_tls_cert {
            Some(f) => Some(f().context("cannot initialize TLS certificate")?),
            None => None,
        };
        let mut current = self.current.lock();
        if let Some(c) = current.as_ref()
            && c.root_cas == tls.root_cas
            && leaf(&c.cert) == leaf(&cert)
        {
            return Ok(Arc::clone(&c.transport));
        }
        // The settings changed: the connections of the previous transport are closed.
        if let Some(c) = current.as_ref() {
            c.transport.close_idle_connections();
        }
        let mut transport = self.base.clone();
        transport.tls = Arc::clone(&tls);
        let transport = Arc::new(transport);
        *current = Some(Current { root_cas: tls.root_cas.clone(), cert, transport: Arc::clone(&transport) });
        Ok(transport)
    }
}

impl RoundTripper for ReloadingTransport {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        self.transport().context("cannot initialize Transport")?.round_trip(request)
    }
}
