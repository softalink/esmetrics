//! The datasource configured with flags.
use std::sync::Arc;

use anyhow::{Context as _, Result};
use esm_http::client::Client as Http;
use esm_http::httputil::{check_url, new_load_balancer_transport};
use esm_http::url::{Url, Values};
use esm_runtime::flagutil::register_secret_flag;
use esm_runtime::gofmt::Quoted;
use esm_runtime::redact;

use super::flags::*;
use super::{Client, QuerierBuilder};
use crate::esmalertutil::client_flags;

/// Must be called before the logger is initialized.
pub fn init_secret_flags() {
    if !SHOW_DATASOURCE_URL.get() {
        register_secret_flag("datasource.url");
    }
    register_secret_flag("datasource.headers");
}

/// Whether to show `-datasource.url`.
pub fn show_datasource_url() -> bool {
    SHOW_DATASOURCE_URL.get()
}

/// Creates the querier from the flags. `extra_params` are added to every request.
pub fn init(mut extra_params: Values) -> Result<Arc<dyn QuerierBuilder>> {
    let addr = ADDR.get();
    let shown = redact::url(&addr);
    check_url(&addr).context("invalid -datasource.url")?;
    let flags = client_flags!("datasource");
    let mut tr = flags.new_transport(&addr, "vmalert_datasource")?;
    tr.disable_keep_alives = DISABLE_KEEP_ALIVE.get();
    tr.max_idle_conns_per_host = usize::try_from(MAX_IDLE_CONNECTIONS.get()).unwrap_or(0);
    tr.max_idle_conns = tr.max_idle_conns.max(tr.max_idle_conns_per_host);
    tr.idle_conn_timeout = IDLE_CONNECTION_TIMEOUT.get();
    let (transport, datasource_url) = new_load_balancer_transport(Arc::new(tr), &Url::parse(&addr)?);

    if ROUND_DIGITS.get() > 0 {
        extra_params.set("round_digits", &ROUND_DIGITS.get().to_string());
    }
    let auth_cfg = flags.auth_config()?;
    auth_cfg
        .get_auth_header()
        .with_context(|| format!("failed to set request auth header to datasource {}", Quoted(&shown)))?;

    let mut client = Client::new_prometheus(
        &datasource_url.to_string(),
        Some(Arc::new(auth_cfg)),
        APPEND_TYPE_PREFIX.get(),
        Http::new(transport),
    );
    client.extra_params = extra_params;
    Ok(Arc::new(client))
}
