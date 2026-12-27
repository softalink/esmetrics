//! `app/vmalert/vmalertutil`.
use std::collections::BTreeMap;

use anyhow::{Context as _, Result, anyhow};
use vm_http::client::Transport;
use vm_http::httpserver::get_path_prefix;
use vm_http::netutil::is_trivial_network_error;
use vm_http::promauth::{self, BasicAuthConfig, Config, HttpClientConfig, OAuth2Config, Secret};
use vm_http::url::Values;
use vm_runtime::flagutil::parse_json_map;
use vm_runtime::gofmt::Quoted;
use vm_runtime::redact;

use crate::flags::FlagVar;

const PREFIX: &str = "/vmalert/";

/// The auth settings of a client, from flags. The empty ones are skipped.
#[derive(Clone, Default)]
pub struct AuthConfigOptions(HttpClientConfig);

impl AuthConfigOptions {
    pub fn new(config: HttpClientConfig) -> Self {
        Self(config)
    }

    #[must_use]
    pub fn with_basic_auth(mut self, username: &str, username_file: &str, password: &str, password_file: &str) -> Self {
        if [username, username_file, password, password_file].iter().any(|s| !s.is_empty()) {
            self.0.basic_auth = Some(BasicAuthConfig {
                username: username.to_owned(),
                username_file: username_file.to_owned(),
                password: Some(Secret(password.to_owned())),
                password_file: password_file.to_owned(),
            });
        }
        self
    }

    #[must_use]
    pub fn with_bearer(mut self, token: &str, token_file: &str) -> Self {
        if !token.is_empty() {
            self.0.bearer_token = Some(Secret(token.to_owned()));
        }
        if !token_file.is_empty() {
            token_file.clone_into(&mut self.0.bearer_token_file);
        }
        self
    }

    /// `scopes` are delimited by `;`.
    #[must_use]
    pub fn with_oauth(
        mut self,
        client_id: &str,
        client_secret: &str,
        client_secret_file: &str,
        token_url: &str,
        scopes: &str,
        endpoint_params: BTreeMap<String, String>,
    ) -> Self {
        if !client_secret_file.is_empty() || !client_secret.is_empty() {
            self.0.oauth2 = Some(OAuth2Config {
                client_id: client_id.to_owned(),
                client_secret: Some(Secret(client_secret.to_owned())),
                client_secret_file: client_secret_file.to_owned(),
                endpoint_params,
                token_url: token_url.to_owned(),
                scopes: scopes.split(';').map(str::to_owned).collect(),
                ..OAuth2Config::default()
            });
        }
        self
    }

    /// `headers` are delimited by `^^`.
    #[must_use]
    pub fn with_headers(mut self, headers: &str) -> Self {
        if !headers.is_empty() {
            self.0.headers = headers.split("^^").map(str::to_owned).collect();
        }
        self
    }

    pub fn new_config(&self) -> Result<Config> {
        self.0.new_config(".")
    }
}

/// The flags which `-datasource`, `-remoteRead` and `-remoteWrite` have in common.
pub(crate) struct ClientFlags {
    /// The name in front of the dot.
    pub prefix: &'static str,
    pub basic_auth_username: &'static FlagVar<String>,
    pub basic_auth_username_file: &'static FlagVar<String>,
    pub basic_auth_password: &'static FlagVar<String>,
    pub basic_auth_password_file: &'static FlagVar<String>,
    pub bearer_token: &'static FlagVar<String>,
    pub bearer_token_file: &'static FlagVar<String>,
    pub headers: &'static FlagVar<String>,
    pub oauth2_client_id: &'static FlagVar<String>,
    pub oauth2_client_secret: &'static FlagVar<String>,
    pub oauth2_client_secret_file: &'static FlagVar<String>,
    pub oauth2_endpoint_params: &'static FlagVar<String>,
    pub oauth2_token_url: &'static FlagVar<String>,
    pub oauth2_scopes: &'static FlagVar<String>,
    pub tls_cert_file: &'static FlagVar<String>,
    pub tls_key_file: &'static FlagVar<String>,
    pub tls_ca_file: &'static FlagVar<String>,
    pub tls_server_name: &'static FlagVar<String>,
    pub tls_insecure_skip_verify: &'static FlagVar<bool>,
}

/// The [`ClientFlags`] with the given prefix, whose flags are in scope.
macro_rules! client_flags {
    ($prefix:literal) => {
        $crate::vmalertutil::ClientFlags {
            prefix: $prefix,
            basic_auth_username: &BASIC_AUTH_USERNAME,
            basic_auth_username_file: &BASIC_AUTH_USERNAME_FILE,
            basic_auth_password: &BASIC_AUTH_PASSWORD,
            basic_auth_password_file: &BASIC_AUTH_PASSWORD_FILE,
            bearer_token: &BEARER_TOKEN,
            bearer_token_file: &BEARER_TOKEN_FILE,
            headers: &HEADERS,
            oauth2_client_id: &OAUTH2_CLIENT_ID,
            oauth2_client_secret: &OAUTH2_CLIENT_SECRET,
            oauth2_client_secret_file: &OAUTH2_CLIENT_SECRET_FILE,
            oauth2_endpoint_params: &OAUTH2_ENDPOINT_PARAMS,
            oauth2_token_url: &OAUTH2_TOKEN_URL,
            oauth2_scopes: &OAUTH2_SCOPES,
            tls_cert_file: &TLS_CERT_FILE,
            tls_key_file: &TLS_KEY_FILE,
            tls_ca_file: &TLS_CA_FILE,
            tls_server_name: &TLS_SERVER_NAME,
            tls_insecure_skip_verify: &TLS_INSECURE_SKIP_VERIFY,
        }
    };
}

pub(crate) use client_flags;

impl ClientFlags {
    /// A transport for the URL `addr` with the TLS settings.
    pub fn new_transport(&self, addr: &str, metrics_prefix: &str) -> Result<Transport> {
        promauth::new_tls_transport(
            &self.tls_cert_file.get(),
            &self.tls_key_file.get(),
            &self.tls_ca_file.get(),
            &self.tls_server_name.get(),
            self.tls_insecure_skip_verify.get(),
            metrics_prefix,
        )
        .with_context(|| format!("failed to create transport for -{}.url={}", self.prefix, Quoted(&redact::url(addr))))
    }

    pub fn auth_config(&self) -> Result<Config> {
        // The params may hold credentials, so they aren't shown.
        let endpoint_params = parse_json_map(&self.oauth2_endpoint_params.get())
            .map_err(|_| anyhow!("cannot parse JSON for -{}.oauth2.endpointParams", self.prefix))?;
        AuthConfigOptions::default()
            .with_basic_auth(
                &self.basic_auth_username.get(),
                &self.basic_auth_username_file.get(),
                &self.basic_auth_password.get(),
                &self.basic_auth_password_file.get(),
            )
            .with_bearer(&self.bearer_token.get(), &self.bearer_token_file.get())
            .with_oauth(
                &self.oauth2_client_id.get(),
                &self.oauth2_client_secret.get(),
                &self.oauth2_client_secret_file.get(),
                &self.oauth2_token_url.get(),
                &self.oauth2_scopes.get(),
                endpoint_params.unwrap_or_default(),
            )
            .with_headers(&self.headers.get())
            .new_config()
            .context("failed to configure auth")
    }
}

/// Whether something between the client and the server may have closed the connection.
pub(crate) fn is_closed_connection(e: &anyhow::Error) -> bool {
    let is_eof = e.chain().any(|c| {
        let kind = c.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
        kind == Some(std::io::ErrorKind::UnexpectedEof) || c.to_string() == "unexpected EOF"
    });
    is_eof || is_trivial_network_error(&format_args!("{e:#}"))
}

/// Adds the params to `q`, replacing those with the same names. A name may have several values.
pub(crate) fn add_params(q: &mut Values, params: &Values) {
    for (k, _) in params.iter() {
        q.del(k);
    }
    for (k, v) in params.iter() {
        q.add(k, v);
    }
}

/// Go's `path.Join("/", ..)`.
pub(crate) fn join_path(parts: &[&str]) -> String {
    let is_rooted = parts.iter().find(|p| !p.is_empty()).is_some_and(|p| p.starts_with('/'));
    let mut names: Vec<&str> = Vec::new();
    for name in parts.iter().flat_map(|p| p.split('/')) {
        match name {
            "" | "." => {}
            ".." if names.last().is_some_and(|last| *last != "..") => {
                names.pop();
            }
            ".." if is_rooted => {}
            _ => names.push(name),
        }
    }
    format!("{}{}", if is_rooted { "/" } else { "" }, names.join("/"))
}

/// The prefix for links in the page at `path`: `/vmalert/` with the path prefix of the server, unless the path
/// already starts with it.
pub fn prefix(path: &str) -> String {
    let path_prefix = get_path_prefix();
    let path_prefix = path_prefix.trim_end_matches('/');
    // Go takes the prefix as a set of characters here.
    let path = path.trim_start_matches(|c| path_prefix.contains(c));
    match (path.starts_with(PREFIX), path_prefix) {
        (true, _) => path_prefix.to_owned(),
        // `url.JoinPath` returns a relative path here.
        (false, "") => PREFIX.trim_start_matches('/').to_owned(),
        (false, _) => format!("{path_prefix}{PREFIX}"),
    }
}

/// `strconv.ParseFloat`.
pub(crate) fn parse_float(s: &str) -> Result<f64> {
    let error = |reason| anyhow!("strconv.ParseFloat: parsing {}: {reason}", Quoted(s));
    let v: f64 = s.parse().map_err(|_| error("invalid syntax"))?;
    if v.is_infinite() && s.contains(|c: char| c.is_ascii_digit()) {
        return Err(error("value out of range"));
    }
    Ok(v)
}

/// The FNV-1a hash of `v` as hexadecimal digits. It covers secrets, so they are noticed when they change.
pub(crate) fn checksum(v: &impl std::fmt::Debug) -> String {
    let mut h = Fnv64::default();
    h.write(format!("{v:?}").as_bytes());
    format!("{:016x}", h.0)
}

/// `hash/fnv.New64a`.
pub(crate) struct Fnv64(pub u64);

impl Default for Fnv64 {
    fn default() -> Self {
        Fnv64(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv64 {
    pub fn write(&mut self, data: &[u8]) {
        for b in data {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

/// The escapes of quicktemplate.
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            _ => out.push(c),
        }
    }
    out
}
