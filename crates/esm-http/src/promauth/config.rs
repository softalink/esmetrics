//! The YAML config structs, <https://prometheus.io/docs/prometheus/latest/configuration/configuration/>.
//!
//! `set_yaml_field` lets a containing struct embed them inline, and `to_yaml` writes the
//! fields back in Go's order with the secrets masked, as the `/config` page needs.
use std::borrow::Cow;
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use esm_runtime::redact;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::options::{Config, Options};
use super::yaml;

const MASKED: &str = "<secret>";

/// A password or a token. It is printed as `<secret>` in YAML and by `Debug`.
#[derive(Clone, Default, PartialEq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(MASKED)
    }
}

/// `Name: value` headers with the secret values hidden.
fn masked_headers(headers: &[String]) -> Vec<String> {
    headers
        .iter()
        .map(|h| match h.split_once(':') {
            Some((name, _)) if redact::is_secret_header(name) => format!("{name}: {MASKED}"),
            Some(_) => h.clone(),
            None => MASKED.to_owned(),
        })
        .collect()
}

/// Parameters with the secret values and the credentials of URLs hidden.
fn masked_params(params: &BTreeMap<String, String>) -> impl Iterator<Item = (&str, Cow<'_, str>)> {
    params.iter().map(|(k, v)| {
        let is_secret = redact::is_secret_name(k.as_bytes());
        (k.as_str(), if is_secret { MASKED.into() } else { redact::query_value(v, &redact::is_secret_name, MASKED) })
    })
}

/// `TLSConfig`. `key` is secret: compare configs with `==`, never by their masked YAML.
#[derive(Clone, Default, PartialEq)]
pub struct TlsConfig {
    pub ca: String,
    pub ca_file: String,
    pub cert: String,
    pub cert_file: String,
    pub key: String,
    pub key_file: String,
    pub server_name: String,
    pub insecure_skip_verify: bool,
    pub min_version: String,
}

impl std::fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsConfig")
            .field("ca_file", &redact::url(&self.ca_file))
            .field("cert_file", &redact::url(&self.cert_file))
            .field("key", &(!self.key.is_empty()).then_some(MASKED))
            .field("key_file", &redact::url(&self.key_file))
            .field("server_name", &self.server_name)
            .field("insecure_skip_verify", &self.insecure_skip_verify)
            .field("min_version", &self.min_version)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct Authorization {
    /// `Bearer` if empty.
    pub auth_type: String,
    pub credentials: Option<Secret>,
    pub credentials_file: String,
}

#[derive(Clone, Default, PartialEq)]
pub struct BasicAuthConfig {
    pub username: String,
    pub username_file: String,
    pub password: Option<Secret>,
    pub password_file: String,
}

#[derive(Clone, Default, PartialEq)]
pub struct OAuth2Config {
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub client_secret_file: String,
    pub scopes: Vec<String>,
    pub token_url: String,
    pub endpoint_params: BTreeMap<String, String>,
    pub tls_config: Option<TlsConfig>,
    pub proxy_url: String,
    pub headers: Vec<String>,
}

#[derive(Clone, Default, PartialEq)]
pub struct HttpClientConfig {
    pub authorization: Option<Authorization>,
    pub basic_auth: Option<BasicAuthConfig>,
    pub bearer_token: Option<Secret>,
    pub bearer_token_file: String,
    pub oauth2: Option<OAuth2Config>,
    pub tls_config: Option<TlsConfig>,
    /// `Name: value` headers sent to the server.
    pub headers: Vec<String>,
    pub follow_redirects: Option<bool>,
}

#[derive(Clone, Default, PartialEq)]
pub struct ProxyClientConfig {
    pub authorization: Option<Authorization>,
    pub basic_auth: Option<BasicAuthConfig>,
    pub bearer_token: Option<Secret>,
    pub bearer_token_file: String,
    pub oauth2: Option<OAuth2Config>,
    pub tls_config: Option<TlsConfig>,
    /// `Name: value` headers sent to the proxy.
    pub headers: Vec<String>,
}

impl std::fmt::Debug for Authorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authorization")
            .field("auth_type", &self.auth_type)
            .field("credentials", &self.credentials)
            .field("credentials_file", &redact::url(&self.credentials_file))
            .finish()
    }
}

impl std::fmt::Debug for BasicAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BasicAuthConfig")
            .field("username", &self.username)
            .field("username_file", &redact::url(&self.username_file))
            .field("password", &self.password)
            .field("password_file", &redact::url(&self.password_file))
            .finish()
    }
}

impl std::fmt::Debug for OAuth2Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuth2Config")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret)
            .field("client_secret_file", &redact::url(&self.client_secret_file))
            .field("scopes", &self.scopes)
            .field("token_url", &redact::url(&self.token_url))
            .field("endpoint_params", &masked_params(&self.endpoint_params).collect::<BTreeMap<_, _>>())
            .field("tls_config", &self.tls_config)
            .field("proxy_url", &redact::url(&self.proxy_url))
            .field("headers", &masked_headers(&self.headers))
            .finish()
    }
}

impl std::fmt::Debug for HttpClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClientConfig")
            .field("authorization", &self.authorization)
            .field("basic_auth", &self.basic_auth)
            .field("bearer_token", &self.bearer_token)
            .field("bearer_token_file", &redact::url(&self.bearer_token_file))
            .field("oauth2", &self.oauth2)
            .field("tls_config", &self.tls_config)
            .field("headers", &masked_headers(&self.headers))
            .field("follow_redirects", &self.follow_redirects)
            .finish()
    }
}

impl std::fmt::Debug for ProxyClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyClientConfig")
            .field("authorization", &self.authorization)
            .field("basic_auth", &self.basic_auth)
            .field("bearer_token", &self.bearer_token)
            .field("bearer_token_file", &redact::url(&self.bearer_token_file))
            .field("oauth2", &self.oauth2)
            .field("tls_config", &self.tls_config)
            .field("headers", &masked_headers(&self.headers))
            .finish()
    }
}

fn secret(v: &Yaml, field: &str) -> Result<Option<Secret>> {
    if v.is_null() {
        return Ok(None);
    }
    yaml::string(v, field).map(|s| Some(Secret(s))).map_err(|e| anyhow!("cannot parse secret: {e}"))
}

fn optional<T>(v: &Yaml, parse: impl Fn(&Yaml) -> Result<T>) -> Result<Option<T>> {
    if v.is_null() { Ok(None) } else { parse(v).map(Some) }
}

/// Fills a nested struct. As in yaml.v2, one which is already there, from a merge key, is filled
/// further.
fn fill_in<T: Default>(dst: &mut Option<T>, v: &Yaml, merge: impl Fn(&mut T, &Yaml) -> Result<()>) -> Result<()> {
    if v.is_null() {
        *dst = None;
        return Ok(());
    }
    merge(dst.get_or_insert_default(), v)
}

fn put(h: &mut Hash, key: &str, value: Yaml) {
    h.insert(Yaml::String(key.to_owned()), value);
}

/// Writes a file path or URL, without the credentials of the latter.
fn put_path(h: &mut Hash, key: &str, value: &str) {
    put_str(h, key, &redact::url(value));
}

/// Writes a string unless it is empty (`omitempty`).
fn put_str(h: &mut Hash, key: &str, value: &str) {
    if !value.is_empty() {
        put(h, key, Yaml::String(value.to_owned()));
    }
}

fn put_secret(h: &mut Hash, key: &str, value: &Option<Secret>) {
    if value.is_some() {
        put(h, key, Yaml::String(MASKED.to_owned()));
    }
}

fn put_list(h: &mut Hash, key: &str, values: &[String]) {
    if !values.is_empty() {
        put(h, key, Yaml::Array(values.iter().cloned().map(Yaml::String).collect()));
    }
}

fn put_struct<T>(h: &mut Hash, key: &str, value: &Option<T>, write: impl Fn(&T, &mut Hash)) {
    if let Some(value) = value {
        let mut inner = Hash::new();
        write(value, &mut inner);
        put(h, key, Yaml::Hash(inner));
    }
}

impl TlsConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        c.merge_yaml(v)?;
        Ok(c)
    }

    /// Sets the fields present in `v`, keeping the rest.
    fn merge_yaml(&mut self, v: &Yaml) -> Result<()> {
        yaml::fill(v, "promauth.TLSConfig", |key, v| {
            let field = match key {
                "ca" => &mut self.ca,
                "ca_file" => &mut self.ca_file,
                "cert" => &mut self.cert,
                "cert_file" => &mut self.cert_file,
                "key" => &mut self.key,
                "key_file" => &mut self.key_file,
                "server_name" => &mut self.server_name,
                "min_version" => &mut self.min_version,
                "insecure_skip_verify" => {
                    self.insecure_skip_verify = yaml::boolean(v, key)?;
                    return Ok(true);
                }
                _ => return Ok(false),
            };
            *field = yaml::string(v, key)?;
            Ok(true)
        })
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_str(h, "ca", &self.ca);
        put_path(h, "ca_file", &self.ca_file);
        put_str(h, "cert", &self.cert);
        put_path(h, "cert_file", &self.cert_file);
        if !self.key.is_empty() {
            put(h, "key", Yaml::String(MASKED.to_owned()));
        }
        put_path(h, "key_file", &self.key_file);
        put_str(h, "server_name", &self.server_name);
        if self.insecure_skip_verify {
            put(h, "insecure_skip_verify", Yaml::Boolean(true));
        }
        put_str(h, "min_version", &self.min_version);
    }
}

impl Authorization {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        c.merge_yaml(v)?;
        Ok(c)
    }

    /// Sets the fields present in `v`, keeping the rest.
    fn merge_yaml(&mut self, v: &Yaml) -> Result<()> {
        yaml::fill(v, "promauth.Authorization", |key, v| {
            match key {
                "type" => self.auth_type = yaml::string(v, key)?,
                "credentials" => self.credentials = secret(v, key)?,
                "credentials_file" => self.credentials_file = yaml::string(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_str(h, "type", &self.auth_type);
        put_secret(h, "credentials", &self.credentials);
        put_path(h, "credentials_file", &self.credentials_file);
    }
}

impl BasicAuthConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        c.merge_yaml(v)?;
        Ok(c)
    }

    /// Sets the fields present in `v`, keeping the rest.
    fn merge_yaml(&mut self, v: &Yaml) -> Result<()> {
        yaml::fill(v, "promauth.BasicAuthConfig", |key, v| {
            match key {
                "username" => self.username = yaml::string(v, key)?,
                "username_file" => self.username_file = yaml::string(v, key)?,
                "password" => self.password = secret(v, key)?,
                "password_file" => self.password_file = yaml::string(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_str(h, "username", &self.username);
        put_path(h, "username_file", &self.username_file);
        put_secret(h, "password", &self.password);
        put_path(h, "password_file", &self.password_file);
    }

    pub fn new_config(&self, base_dir: &str) -> Result<Config> {
        Options { base_dir: base_dir.to_owned(), basic_auth: Some(self.clone()), ..Options::default() }.new_config()
    }
}

impl OAuth2Config {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        c.merge_yaml(v)?;
        Ok(c)
    }

    /// Sets the fields present in `v`, keeping the rest.
    fn merge_yaml(&mut self, v: &Yaml) -> Result<()> {
        yaml::fill(v, "promauth.OAuth2Config", |key, v| {
            match key {
                "client_id" => self.client_id = yaml::string(v, key)?,
                "client_secret" => self.client_secret = secret(v, key)?,
                "client_secret_file" => self.client_secret_file = yaml::string(v, key)?,
                "scopes" => self.scopes = yaml::string_list(v, key)?,
                "token_url" => self.token_url = yaml::string(v, key)?,
                "endpoint_params" => {
                    for (k, v) in yaml::mapping(v, "map[string]string")? {
                        let value = yaml::string(v, key)?;
                        if self.endpoint_params.insert(k.clone(), value).is_some() {
                            return Err(anyhow!("yaml: key {k:?} already set in map"));
                        }
                    }
                }
                "tls_config" => fill_in(&mut self.tls_config, v, TlsConfig::merge_yaml)?,
                "proxy_url" => self.proxy_url = yaml::string(v, key)?,
                "headers" => self.headers = yaml::string_list(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put(h, "client_id", Yaml::String(self.client_id.clone()));
        put_secret(h, "client_secret", &self.client_secret);
        put_path(h, "client_secret_file", &self.client_secret_file);
        put_list(h, "scopes", &self.scopes);
        put(h, "token_url", Yaml::String(redact::url(&self.token_url).into_owned()));
        if !self.endpoint_params.is_empty() {
            let params = masked_params(&self.endpoint_params);
            let params = params.map(|(k, v)| (Yaml::String(k.to_owned()), Yaml::String(v.into_owned())));
            put(h, "endpoint_params", Yaml::Hash(params.collect()));
        }
        put_struct(h, "tls_config", &self.tls_config, TlsConfig::to_yaml);
        put_str(h, "proxy_url", &redact::url(&self.proxy_url));
        put_list(h, "headers", &masked_headers(&self.headers));
    }
}

impl HttpClientConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "promauth.HTTPClientConfig", |key, v| c.set_yaml_field(key, v))?;
        Ok(c)
    }

    /// Sets the field named `key`; false if there is none.
    pub fn set_yaml_field(&mut self, key: &str, v: &Yaml) -> Result<bool> {
        match key {
            "authorization" => fill_in(&mut self.authorization, v, Authorization::merge_yaml)?,
            "basic_auth" => fill_in(&mut self.basic_auth, v, BasicAuthConfig::merge_yaml)?,
            "bearer_token" => self.bearer_token = secret(v, key)?,
            "bearer_token_file" => self.bearer_token_file = yaml::string(v, key)?,
            "oauth2" => fill_in(&mut self.oauth2, v, OAuth2Config::merge_yaml)?,
            "tls_config" => fill_in(&mut self.tls_config, v, TlsConfig::merge_yaml)?,
            "headers" => self.headers = yaml::string_list(v, key)?,
            "follow_redirects" => {
                self.follow_redirects = optional(v, |v| yaml::boolean(v, "follow_redirects"))?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_struct(h, "authorization", &self.authorization, Authorization::to_yaml);
        put_struct(h, "basic_auth", &self.basic_auth, BasicAuthConfig::to_yaml);
        put_secret(h, "bearer_token", &self.bearer_token);
        put_path(h, "bearer_token_file", &self.bearer_token_file);
        put_struct(h, "oauth2", &self.oauth2, OAuth2Config::to_yaml);
        put_struct(h, "tls_config", &self.tls_config, TlsConfig::to_yaml);
        put_list(h, "headers", &masked_headers(&self.headers));
        if let Some(follow) = self.follow_redirects {
            put(h, "follow_redirects", Yaml::Boolean(follow));
        }
    }

    pub fn new_config(&self, base_dir: &str) -> Result<Config> {
        Options {
            base_dir: base_dir.to_owned(),
            authorization: self.authorization.clone(),
            basic_auth: self.basic_auth.clone(),
            bearer_token: self.bearer_token.clone().unwrap_or_default().0,
            bearer_token_file: self.bearer_token_file.clone(),
            oauth2: self.oauth2.clone(),
            tls_config: self.tls_config.clone(),
            headers: self.headers.clone(),
        }
        .new_config()
    }
}

impl ProxyClientConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "promauth.ProxyClientConfig", |key, v| c.set_yaml_field(key, v))?;
        Ok(c)
    }

    /// Sets the `proxy_*` field named `key`; false if there is none.
    pub fn set_yaml_field(&mut self, key: &str, v: &Yaml) -> Result<bool> {
        match key {
            "proxy_authorization" => fill_in(&mut self.authorization, v, Authorization::merge_yaml)?,
            "proxy_basic_auth" => fill_in(&mut self.basic_auth, v, BasicAuthConfig::merge_yaml)?,
            "proxy_bearer_token" => self.bearer_token = secret(v, key)?,
            "proxy_bearer_token_file" => self.bearer_token_file = yaml::string(v, key)?,
            "proxy_oauth2" => fill_in(&mut self.oauth2, v, OAuth2Config::merge_yaml)?,
            "proxy_tls_config" => fill_in(&mut self.tls_config, v, TlsConfig::merge_yaml)?,
            "proxy_headers" => self.headers = yaml::string_list(v, key)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_struct(h, "proxy_authorization", &self.authorization, Authorization::to_yaml);
        put_struct(h, "proxy_basic_auth", &self.basic_auth, BasicAuthConfig::to_yaml);
        put_secret(h, "proxy_bearer_token", &self.bearer_token);
        put_path(h, "proxy_bearer_token_file", &self.bearer_token_file);
        put_struct(h, "proxy_oauth2", &self.oauth2, OAuth2Config::to_yaml);
        put_struct(h, "proxy_tls_config", &self.tls_config, TlsConfig::to_yaml);
        put_list(h, "proxy_headers", &masked_headers(&self.headers));
    }

    pub fn new_config(&self, base_dir: &str) -> Result<Config> {
        Options {
            base_dir: base_dir.to_owned(),
            authorization: self.authorization.clone(),
            basic_auth: self.basic_auth.clone(),
            bearer_token: self.bearer_token.clone().unwrap_or_default().0,
            bearer_token_file: self.bearer_token_file.clone(),
            oauth2: self.oauth2.clone(),
            tls_config: self.tls_config.clone(),
            headers: self.headers.clone(),
        }
        .new_config()
    }
}
