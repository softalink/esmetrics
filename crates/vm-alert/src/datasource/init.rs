//! The datasource configured with flags.
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use vm_http::client::Client as Http;
use vm_http::httputil::{check_url, new_load_balancer_transport};
use vm_http::promauth;
use vm_http::url::{Url, Values};
use vm_runtime::flagutil::{parse_json_map, register_secret_flag};
use vm_runtime::gofmt::Quoted;
use vm_runtime::redact;

use super::flags::*;
use super::{Client, QuerierBuilder};
use crate::vmalertutil::AuthConfigOptions;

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
    let mut tr = promauth::new_tls_transport(
        &TLS_CERT_FILE.get(),
        &TLS_KEY_FILE.get(),
        &TLS_CA_FILE.get(),
        &TLS_SERVER_NAME.get(),
        TLS_INSECURE_SKIP_VERIFY.get(),
        "vmalert_datasource",
    )
    .with_context(|| format!("failed to create transport for -datasource.url={}", Quoted(&shown)))?;
    tr.disable_keep_alives = DISABLE_KEEP_ALIVE.get();
    tr.max_idle_conns_per_host = usize::try_from(MAX_IDLE_CONNECTIONS.get()).unwrap_or(0);
    tr.max_idle_conns = tr.max_idle_conns.max(tr.max_idle_conns_per_host);
    tr.idle_conn_timeout = IDLE_CONNECTION_TIMEOUT.get();
    let (transport, datasource_url) = new_load_balancer_transport(Arc::new(tr), &Url::parse(&addr)?);

    if ROUND_DIGITS.get() > 0 {
        extra_params.set("round_digits", &ROUND_DIGITS.get().to_string());
    }
    // The params may hold credentials, so they aren't shown.
    let endpoint_params = parse_json_map(&OAUTH2_ENDPOINT_PARAMS.get())
        .map_err(|_| anyhow!("cannot parse JSON for -datasource.oauth2.endpointParams"))?;
    let auth_cfg = AuthConfigOptions::default()
        .with_basic_auth(
            &BASIC_AUTH_USERNAME.get(),
            &BASIC_AUTH_USERNAME_FILE.get(),
            &BASIC_AUTH_PASSWORD.get(),
            &BASIC_AUTH_PASSWORD_FILE.get(),
        )
        .with_bearer(&BEARER_TOKEN.get(), &BEARER_TOKEN_FILE.get())
        .with_oauth(
            &OAUTH2_CLIENT_ID.get(),
            &OAUTH2_CLIENT_SECRET.get(),
            &OAUTH2_CLIENT_SECRET_FILE.get(),
            &OAUTH2_TOKEN_URL.get(),
            &OAUTH2_SCOPES.get(),
            endpoint_params.unwrap_or_default(),
        )
        .with_headers(&HEADERS.get())
        .new_config()
        .context("failed to configure auth")?;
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
