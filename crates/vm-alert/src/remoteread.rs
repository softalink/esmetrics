//! `app/vmalert/remoteread`: the datasource for restoring the state of alerts.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use vm_http::client::Client as Http;
use vm_http::httputil::{check_url, new_load_balancer_transport};
use vm_http::url::Url;
use vm_runtime::flagutil::register_secret_flag;

use crate::datasource::{Client, QuerierBuilder};
use crate::flags::flag_var;
use crate::vmalertutil::client_flags;

flag_var!(ADDR: String, "remoteRead.url", String::new(),
    "Optional URL to datasource compatible with Prometheus querying API. It can be single node VictoriaMetrics, vmselect or Prometheus. Remote read is used to restore alerts state. This configuration makes sense only if vmalert was configured with '-remoteWrite.url' before and has been successfully persisted its state. Supports address in the form of IP address with a port (e.g., http://127.0.0.1:8428) or DNS SRV record. See also '-remoteRead.disablePathAppend', '-remoteRead.showURL'.");
flag_var!(SHOW_REMOTE_READ_URL: bool, "remoteRead.showURL", false,
    "Whether to show -remoteRead.url in the exported metrics. It is hidden by default, since it can contain sensitive info such as auth key");
flag_var!(HEADERS: String, "remoteRead.headers", String::new(),
    "Optional HTTP headers to send with each request to the corresponding -remoteRead.url. For example, -remoteRead.headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding -remoteRead.url. Multiple headers must be delimited by '^^': -remoteRead.headers='header1:value1^^header2:value2'");
flag_var!(BASIC_AUTH_USERNAME: String, "remoteRead.basicAuth.username", String::new(),
    "Optional basic auth username for -remoteRead.url");
flag_var!(BASIC_AUTH_USERNAME_FILE: String, "remoteRead.basicAuth.usernameFile", String::new(),
    "Optional path to basic auth username to use for -remoteRead.url");
flag_var!(BASIC_AUTH_PASSWORD: String, "remoteRead.basicAuth.password", String::new(),
    "Optional basic auth password for -remoteRead.url");
flag_var!(BASIC_AUTH_PASSWORD_FILE: String, "remoteRead.basicAuth.passwordFile", String::new(),
    "Optional path to basic auth password to use for -remoteRead.url");
flag_var!(BEARER_TOKEN: String, "remoteRead.bearerToken", String::new(),
    "Optional bearer auth token to use for -remoteRead.url.");
flag_var!(BEARER_TOKEN_FILE: String, "remoteRead.bearerTokenFile", String::new(),
    "Optional path to bearer token file to use for -remoteRead.url.");
flag_var!(IDLE_CONNECTION_TIMEOUT: Duration, "remoteRead.idleConnTimeout", Duration::from_secs(50),
    "Defines a duration for idle (keep-alive connections) to exist. Consider settings this value less to the value of \"-http.idleConnTimeout\". It must prevent possible \"write: broken pipe\" and \"read: connection reset by peer\" errors.");
flag_var!(TLS_INSECURE_SKIP_VERIFY: bool, "remoteRead.tlsInsecureSkipVerify", false,
    "Whether to skip tls verification when connecting to -remoteRead.url");
flag_var!(TLS_CERT_FILE: String, "remoteRead.tlsCertFile", String::new(),
    "Optional path to client-side TLS certificate file to use when connecting to -remoteRead.url");
flag_var!(TLS_KEY_FILE: String, "remoteRead.tlsKeyFile", String::new(),
    "Optional path to client-side TLS certificate key to use when connecting to -remoteRead.url");
flag_var!(TLS_CA_FILE: String, "remoteRead.tlsCAFile", String::new(),
    "Optional path to TLS CA file to use for verifying connections to -remoteRead.url. By default, system CA is used");
flag_var!(TLS_SERVER_NAME: String, "remoteRead.tlsServerName", String::new(),
    "Optional TLS server name to use for connections to -remoteRead.url. By default, the server name from -remoteRead.url is used");
flag_var!(OAUTH2_CLIENT_ID: String, "remoteRead.oauth2.clientID", String::new(),
    "Optional OAuth2 clientID to use for -remoteRead.url.");
flag_var!(OAUTH2_CLIENT_SECRET: String, "remoteRead.oauth2.clientSecret", String::new(),
    "Optional OAuth2 clientSecret to use for -remoteRead.url.");
flag_var!(OAUTH2_CLIENT_SECRET_FILE: String, "remoteRead.oauth2.clientSecretFile", String::new(),
    "Optional OAuth2 clientSecretFile to use for -remoteRead.url.");
flag_var!(OAUTH2_ENDPOINT_PARAMS: String, "remoteRead.oauth2.endpointParams", String::new(),
    "Optional OAuth2 endpoint parameters to use for -remoteRead.url . The endpoint parameters must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}");
flag_var!(OAUTH2_TOKEN_URL: String, "remoteRead.oauth2.tokenUrl", String::new(),
    "Optional OAuth2 tokenURL to use for -remoteRead.url. ");
flag_var!(OAUTH2_SCOPES: String, "remoteRead.oauth2.scopes", String::new(),
    "Optional OAuth2 scopes to use for -remoteRead.url. Scopes must be delimited by ';'.");

/// Must be called before the logger is initialized.
pub fn init_secret_flags() {
    if !SHOW_REMOTE_READ_URL.get() {
        register_secret_flag("remoteRead.url");
    }
    register_secret_flag("remoteRead.headers");
}

/// Creates the querier from the flags; `None` without `-remoteRead.url`.
pub fn init() -> Result<Option<Arc<dyn QuerierBuilder>>> {
    let addr = ADDR.get();
    if addr.is_empty() {
        return Ok(None);
    }
    check_url(&addr).context("invalid -remoteRead.url")?;
    let flags = client_flags!("remoteRead");
    let mut transport = flags.new_transport(&addr, "vmalert_remoteread")?;
    transport.idle_conn_timeout = IDLE_CONNECTION_TIMEOUT.get();
    let (transport, url) = new_load_balancer_transport(Arc::new(transport), &Url::parse(&addr)?);
    let auth_cfg = Some(Arc::new(flags.auth_config()?));
    Ok(Some(Arc::new(Client::new_prometheus(&url.to_string(), auth_cfg, false, Http::new(transport)))))
}
