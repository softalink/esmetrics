//! `lib/promauth`: the auth, TLS and header settings of scraping, service discovery and pushing.
mod config;
mod oauth2;
mod options;
mod roundtripper;
pub mod yaml;

pub use config::{
    Authorization, BasicAuthConfig, HttpClientConfig, OAuth2Config, ProxyClientConfig, Secret, TlsConfig,
};
pub(crate) use options::secret_path;
pub use options::{Config, Options};

use std::sync::Arc;

use anyhow::Result;

use crate::client::Transport;
use crate::httputil::new_transport;
use crate::tls::TlsConfig as ClientTlsConfig;

/// A [`Config`] built from certificate files.
pub fn new_tls_config(
    cert_file: &str,
    key_file: &str,
    ca_file: &str,
    server_name: &str,
    insecure_skip_verify: bool,
) -> Result<Arc<ClientTlsConfig>> {
    let tls = TlsConfig {
        cert_file: cert_file.to_owned(),
        key_file: key_file.to_owned(),
        ca_file: ca_file.to_owned(),
        server_name: server_name.to_owned(),
        insecure_skip_verify,
        ..TlsConfig::default()
    };
    Options { tls_config: Some(tls), ..Options::default() }.new_config()?.get_tls_config()
}

/// A transport with the given TLS settings.
pub fn new_tls_transport(
    cert_file: &str,
    key_file: &str,
    ca_file: &str,
    server_name: &str,
    insecure_skip_verify: bool,
    metrics_prefix: &str,
) -> Result<Transport> {
    let tls = new_tls_config(cert_file, key_file, ca_file, server_name, insecure_skip_verify)?;
    let mut transport = new_transport(metrics_prefix);
    transport.tls = tls;
    Ok(transport)
}

#[cfg(test)]
mod tests;
