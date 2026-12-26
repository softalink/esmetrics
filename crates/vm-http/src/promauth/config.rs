//! The YAML config structs, <https://prometheus.io/docs/prometheus/latest/configuration/configuration/>.
//!
//! `set_yaml_field` lets a containing struct embed them inline, and `to_yaml` writes the
//! fields back in Go's order with the secrets masked, as the `/config` page needs.
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::options::{Config, Options};
use super::yaml;

/// A password or a token. It is printed as `<secret>` in YAML.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Secret(pub String);

#[derive(Clone, Debug, Default, PartialEq)]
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Authorization {
    /// `Bearer` if empty.
    pub auth_type: String,
    pub credentials: Option<Secret>,
    pub credentials_file: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BasicAuthConfig {
    pub username: String,
    pub username_file: String,
    pub password: Option<Secret>,
    pub password_file: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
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

#[derive(Clone, Debug, Default, PartialEq)]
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

#[derive(Clone, Debug, Default, PartialEq)]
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

fn secret(v: &Yaml, field: &str) -> Result<Option<Secret>> {
    if v.is_null() {
        return Ok(None);
    }
    yaml::string(v, field).map(|s| Some(Secret(s))).map_err(|e| anyhow!("cannot parse secret: {e}"))
}

fn optional<T: Default>(v: &Yaml, parse: impl Fn(&Yaml) -> Result<T>) -> Result<Option<T>> {
    if v.is_null() { Ok(None) } else { parse(v).map(Some) }
}

fn put(h: &mut Hash, key: &str, value: Yaml) {
    h.insert(Yaml::String(key.to_owned()), value);
}

/// Writes a string unless it is empty (`omitempty`).
fn put_str(h: &mut Hash, key: &str, value: &str) {
    if !value.is_empty() {
        put(h, key, Yaml::String(value.to_owned()));
    }
}

fn put_secret(h: &mut Hash, key: &str, value: &Option<Secret>) {
    if value.is_some() {
        put(h, key, Yaml::String("<secret>".to_owned()));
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
        yaml::fill(v, "promauth.TLSConfig", |key, v| {
            let field = match key {
                "ca" => &mut c.ca,
                "ca_file" => &mut c.ca_file,
                "cert" => &mut c.cert,
                "cert_file" => &mut c.cert_file,
                "key" => &mut c.key,
                "key_file" => &mut c.key_file,
                "server_name" => &mut c.server_name,
                "min_version" => &mut c.min_version,
                "insecure_skip_verify" => {
                    c.insecure_skip_verify = yaml::boolean(v, key)?;
                    return Ok(true);
                }
                _ => return Ok(false),
            };
            *field = yaml::string(v, key)?;
            Ok(true)
        })?;
        Ok(c)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_str(h, "ca", &self.ca);
        put_str(h, "ca_file", &self.ca_file);
        put_str(h, "cert", &self.cert);
        put_str(h, "cert_file", &self.cert_file);
        put_str(h, "key", &self.key);
        put_str(h, "key_file", &self.key_file);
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
        yaml::fill(v, "promauth.Authorization", |key, v| {
            match key {
                "type" => c.auth_type = yaml::string(v, key)?,
                "credentials" => c.credentials = secret(v, key)?,
                "credentials_file" => c.credentials_file = yaml::string(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_str(h, "type", &self.auth_type);
        put_secret(h, "credentials", &self.credentials);
        put_str(h, "credentials_file", &self.credentials_file);
    }
}

impl BasicAuthConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "promauth.BasicAuthConfig", |key, v| {
            match key {
                "username" => c.username = yaml::string(v, key)?,
                "username_file" => c.username_file = yaml::string(v, key)?,
                "password" => c.password = secret(v, key)?,
                "password_file" => c.password_file = yaml::string(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_str(h, "username", &self.username);
        put_str(h, "username_file", &self.username_file);
        put_secret(h, "password", &self.password);
        put_str(h, "password_file", &self.password_file);
    }

    pub fn new_config(&self, base_dir: &str) -> Result<Config> {
        Options { base_dir: base_dir.to_owned(), basic_auth: Some(self.clone()), ..Options::default() }.new_config()
    }
}

impl OAuth2Config {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "promauth.OAuth2Config", |key, v| {
            match key {
                "client_id" => c.client_id = yaml::string(v, key)?,
                "client_secret" => c.client_secret = secret(v, key)?,
                "client_secret_file" => c.client_secret_file = yaml::string(v, key)?,
                "scopes" => c.scopes = yaml::string_list(v, key)?,
                "token_url" => c.token_url = yaml::string(v, key)?,
                "endpoint_params" => {
                    c.endpoint_params = yaml::mapping(v, "map[string]string")?
                        .into_iter()
                        .map(|(k, v)| Ok((k, yaml::string(v, key)?)))
                        .collect::<Result<_>>()?;
                }
                "tls_config" => c.tls_config = optional(v, TlsConfig::from_yaml)?,
                "proxy_url" => c.proxy_url = yaml::string(v, key)?,
                "headers" => c.headers = yaml::string_list(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put(h, "client_id", Yaml::String(self.client_id.clone()));
        put_secret(h, "client_secret", &self.client_secret);
        put_str(h, "client_secret_file", &self.client_secret_file);
        put_list(h, "scopes", &self.scopes);
        put(h, "token_url", Yaml::String(self.token_url.clone()));
        if !self.endpoint_params.is_empty() {
            let params = self.endpoint_params.iter();
            let params = params.map(|(k, v)| (Yaml::String(k.clone()), Yaml::String(v.clone())));
            put(h, "endpoint_params", Yaml::Hash(params.collect()));
        }
        put_struct(h, "tls_config", &self.tls_config, TlsConfig::to_yaml);
        put_str(h, "proxy_url", &self.proxy_url);
        put_list(h, "headers", &self.headers);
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
            "authorization" => self.authorization = optional(v, Authorization::from_yaml)?,
            "basic_auth" => self.basic_auth = optional(v, BasicAuthConfig::from_yaml)?,
            "bearer_token" => self.bearer_token = secret(v, key)?,
            "bearer_token_file" => self.bearer_token_file = yaml::string(v, key)?,
            "oauth2" => self.oauth2 = optional(v, OAuth2Config::from_yaml)?,
            "tls_config" => self.tls_config = optional(v, TlsConfig::from_yaml)?,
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
        put_str(h, "bearer_token_file", &self.bearer_token_file);
        put_struct(h, "oauth2", &self.oauth2, OAuth2Config::to_yaml);
        put_struct(h, "tls_config", &self.tls_config, TlsConfig::to_yaml);
        put_list(h, "headers", &self.headers);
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
            "proxy_authorization" => self.authorization = optional(v, Authorization::from_yaml)?,
            "proxy_basic_auth" => self.basic_auth = optional(v, BasicAuthConfig::from_yaml)?,
            "proxy_bearer_token" => self.bearer_token = secret(v, key)?,
            "proxy_bearer_token_file" => self.bearer_token_file = yaml::string(v, key)?,
            "proxy_oauth2" => self.oauth2 = optional(v, OAuth2Config::from_yaml)?,
            "proxy_tls_config" => self.tls_config = optional(v, TlsConfig::from_yaml)?,
            "proxy_headers" => self.headers = yaml::string_list(v, key)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn to_yaml(&self, h: &mut Hash) {
        put_struct(h, "proxy_authorization", &self.authorization, Authorization::to_yaml);
        put_struct(h, "proxy_basic_auth", &self.basic_auth, BasicAuthConfig::to_yaml);
        put_secret(h, "proxy_bearer_token", &self.bearer_token);
        put_str(h, "proxy_bearer_token_file", &self.bearer_token_file);
        put_struct(h, "proxy_oauth2", &self.oauth2, OAuth2Config::to_yaml);
        put_struct(h, "proxy_tls_config", &self.tls_config, TlsConfig::to_yaml);
        put_list(h, "proxy_headers", &self.headers);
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
