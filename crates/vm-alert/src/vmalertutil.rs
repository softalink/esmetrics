//! `app/vmalert/vmalertutil`.
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use vm_http::httpserver::get_path_prefix;
use vm_http::promauth::{BasicAuthConfig, Config, HttpClientConfig, OAuth2Config, Secret};
use vm_runtime::gofmt::Quoted;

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

/// The prefix for links in the page at `path`: `/vmalert/` with the path prefix of the server, unless the path
/// already starts with it.
pub fn prefix(path: &str) -> String {
    let path_prefix = get_path_prefix();
    let path_prefix = path_prefix.trim_end_matches('/');
    // Go takes the prefix as a set of characters here.
    let path = path.trim_start_matches(|c| path_prefix.contains(c));
    if path.starts_with(PREFIX) { path_prefix.to_owned() } else { format!("{path_prefix}{PREFIX}") }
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
