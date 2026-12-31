//! What the SD configs of this crate have in common: the inline HTTP and proxy
//! settings, the JSON decoding and the registration.
use std::any::Any;
use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use esm_http::promauth::{
    Authorization, BasicAuthConfig, Config as AuthConfig, HttpClientConfig, OAuth2Config, ProxyClientConfig, Secret,
    yaml,
};
use esm_http::proxy::ProxyUrl;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::error::Category;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::SdConfig;
use crate::discoveryutil::Client;
use crate::redact::{hide, redact_text, redact_url};
use crate::yamlconv::{mask_secrets, plain, put, text};

/// Registers the provider of the `*_sd_configs` list `$key`.
macro_rules! register {
    ($key:literal, $config:ty, $interval:ident) => {
        inventory::submit! {
            $crate::discovery::SdProvider {
                key: $key,
                parse: |v| Ok(std::sync::Arc::new(<$config>::from_yaml(v)?)),
                check_interval: || *$interval.get(),
            }
        }
    };
}
pub(crate) use register;

/// The values of the auth settings which `esm_http` may repeat in its errors.
pub(crate) fn secrets_of<'a>(
    bearer_token: &'a Option<Secret>,
    authorization: &'a Option<Authorization>,
    basic_auth: &'a Option<BasicAuthConfig>,
    oauth2: &'a Option<OAuth2Config>,
    headers: &'a [String],
) -> Vec<&'a str> {
    let values = [
        bearer_token.as_ref(),
        authorization.as_ref().and_then(|a| a.credentials.as_ref()),
        basic_auth.as_ref().and_then(|b| b.password.as_ref()),
        oauth2.as_ref().and_then(|o| o.client_secret.as_ref()),
    ];
    let mut secrets: Vec<&str> = values.into_iter().flatten().map(|s| s.0.as_str()).collect();
    secrets.extend(headers.iter().flat_map(|h| [h.as_str(), h.trim()]));
    secrets
}

/// The `HTTPClientConfig`, `proxy_url` and `ProxyClientConfig` fields of an SD config.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HttpSettings {
    pub http: HttpClientConfig,
    pub proxy_url: Option<ProxyUrl>,
    pub proxy: ProxyClientConfig,
}

/// Parses a `proxy_url` without echoing its credentials.
pub(crate) fn parse_proxy_url(v: &Yaml) -> Result<Option<ProxyUrl>> {
    if v.is_null() {
        return Ok(None);
    }
    let s = yaml::string(v, "proxy_url")?;
    s.parse::<ProxyUrl>().map(Some).map_err(|e| hide(&anyhow!("{e:#}"), &[&s]))
}

impl HttpSettings {
    /// Sets the field named `key`; false if there is none.
    pub fn set_yaml_field(&mut self, key: &str, v: &Yaml) -> Result<bool> {
        if key == "proxy_url" {
            self.proxy_url = parse_proxy_url(v)?;
            return Ok(true);
        }
        Ok(self.http.set_yaml_field(key, v)? || self.proxy.set_yaml_field(key, v)?)
    }

    pub fn proxy_url_to_yaml(&self, h: &mut Hash) {
        put_proxy_url(h, &self.proxy_url);
    }

    /// The fields in the order most SD configs declare them.
    pub fn to_yaml(&self, h: &mut Hash) {
        self.http.to_yaml(h);
        self.proxy_url_to_yaml(h);
        self.proxy.to_yaml(h);
    }

    /// The auth config of the requests.
    pub fn auth(&self, base_dir: &str) -> Result<AuthConfig> {
        self.http.new_config(base_dir).map_err(|e| {
            let h = &self.http;
            let secrets = secrets_of(&h.bearer_token, &h.authorization, &h.basic_auth, &h.oauth2, &h.headers);
            anyhow!("cannot parse auth config: {}", redact_text(&format!("{:#}", hide(&e, &secrets))))
        })
    }

    pub fn proxy_auth(&self, base_dir: &str) -> Result<AuthConfig> {
        self.proxy.new_config(base_dir).map_err(|e| {
            let p = &self.proxy;
            let secrets = secrets_of(&p.bearer_token, &p.authorization, &p.basic_auth, &p.oauth2, &p.headers);
            anyhow!("cannot parse proxy auth config: {}", redact_text(&format!("{:#}", hide(&e, &secrets))))
        })
    }

    /// A discovery client of `api_server` with these settings.
    pub fn new_client(&self, base_dir: &str, api_server: &str) -> Result<Client> {
        let auth = self.auth(base_dir)?;
        self.client_with_auth(base_dir, api_server, auth)
    }

    pub fn client_with_auth(&self, base_dir: &str, api_server: &str, auth: AuthConfig) -> Result<Client> {
        let proxy_auth = self.proxy_auth(base_dir)?;
        Client::new(
            api_server,
            Some(std::sync::Arc::new(auth)),
            self.proxy_url.clone(),
            Some(std::sync::Arc::new(proxy_auth)),
            &self.http,
        )
        .map_err(|e| anyhow!("cannot create HTTP client for {:?}: {e:#}", redact_url(api_server)))
    }
}

/// `server`, or `default` if empty, with `http://` or, if TLS is configured, `https://`
/// unless it has a scheme.
pub(crate) fn with_scheme(server: &str, default: &str, settings: &HttpSettings) -> String {
    let server = if server.is_empty() { default } else { server };
    if server.contains("://") {
        return server.to_owned();
    }
    let scheme = if settings.http.tls_config.is_some() { "https" } else { "http" };
    format!("{scheme}://{server}")
}

pub(crate) fn put_proxy_url(h: &mut Hash, proxy_url: &Option<ProxyUrl>) {
    if let Some(u) = proxy_url {
        put(h, "proxy_url", text(u.to_string()));
    }
}

/// `omitempty` string.
pub(crate) fn put_str(h: &mut Hash, key: &str, value: &str) {
    if !value.is_empty() {
        put(h, key, text(value));
    }
}

pub(crate) fn put_list(h: &mut Hash, key: &str, values: &[String]) {
    if !values.is_empty() {
        put(h, key, Yaml::Array(values.iter().map(|v| text(v.as_str())).collect()));
    }
}

/// `omitempty` number.
pub(crate) fn put_num(h: &mut Hash, key: &str, value: i64) {
    if value != 0 {
        put(h, key, plain(value));
    }
}

/// The masked YAML mapping.
pub(crate) fn finish(h: Hash) -> Yaml {
    let mut v = Yaml::Hash(h);
    mask_secrets(&mut v, "");
    v
}

/// An optional field, as Go's pointer fields are.
pub(crate) fn opt_string(v: &Yaml, key: &str) -> Result<Option<String>> {
    if v.is_null() { Ok(None) } else { yaml::string(v, key).map(Some) }
}

pub(crate) fn int(v: &Yaml, key: &str) -> Result<i64> {
    if v.is_null() {
        return Ok(0);
    }
    let s = yaml::string(v, key)?;
    s.replace('_', "").parse().map_err(|_| anyhow!("cannot unmarshal field {key} into int"))
}

pub(crate) fn opt_bool(v: &Yaml, key: &str) -> Result<Option<bool>> {
    if v.is_null() { Ok(None) } else { yaml::boolean(v, key).map(Some) }
}

/// A `promauth.Secret`; errors don't echo the value.
pub(crate) fn opt_secret(v: &Yaml, key: &str) -> Result<Option<Secret>> {
    if v.is_null() {
        return Ok(None);
    }
    yaml::string(v, key).map(|s| Some(Secret(s))).map_err(|_| anyhow!("cannot parse secret {key}"))
}

pub(crate) fn string_map(v: &Yaml, key: &str) -> Result<BTreeMap<String, String>> {
    if v.is_null() {
        return Ok(BTreeMap::new());
    }
    yaml::mapping(v, key)?.into_iter().map(|(k, v)| Ok((k, yaml::string(v, key)?))).collect()
}

/// A secret field without `omitempty`.
pub(crate) fn secret_or_null(s: &Option<Secret>) -> Yaml {
    if s.is_some() { text(crate::yamlconv::SECRET) } else { Yaml::Null }
}

/// Whether `other` is a `T` equal to `this`, secrets included.
pub(crate) fn same<T: PartialEq + Any>(this: &T, other: &dyn SdConfig) -> bool {
    (other as &dyn Any).downcast_ref::<T>().is_some_and(|o| o == this)
}

/// State which doesn't take part in the comparison of configs.
#[derive(Debug, Default)]
pub(crate) struct Runtime<T>(pub parking_lot::Mutex<T>);

impl<T> PartialEq for Runtime<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

fn remove_nulls(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|_, v| !v.is_null());
            m.values_mut().for_each(remove_nulls);
        }
        Value::Array(a) => a.iter_mut().for_each(remove_nulls),
        _ => {}
    }
}

/// A JSON error which doesn't quote the input. The messages of serde for values of a wrong
/// type hold the value, so only their kind is kept.
#[derive(Debug)]
pub(crate) struct JsonError {
    message: String,
    is_eof: bool,
}

impl JsonError {
    /// Whether the input ended too early.
    pub fn is_eof(&self) -> bool {
        self.is_eof
    }
}

impl From<serde_json::Error> for JsonError {
    fn from(e: serde_json::Error) -> Self {
        let message = match e.classify() {
            // These messages are fixed texts with a position.
            Category::Syntax | Category::Eof | Category::Io => e.to_string(),
            Category::Data => {
                const KINDS: [&str; 7] = [
                    "invalid type",
                    "invalid value",
                    "invalid length",
                    "unknown variant",
                    "unknown field",
                    "missing field",
                    "duplicate field",
                ];
                let text = e.to_string();
                let kind = KINDS.into_iter().find(|k| text.starts_with(k)).unwrap_or("unexpected data");
                // What was expected is a text of the program, after the last value.
                let expected = ["invalid type", "invalid value", "invalid length"]
                    .contains(&kind)
                    .then(|| text.rsplit_once(", expected "))
                    .flatten()
                    .map(|(_, tail)| tail.split(" at line ").next().unwrap_or(tail));
                let what = expected.map_or_else(|| kind.to_owned(), |x| format!("{kind}, expected {x}"));
                match e.line() {
                    0 => format!("{what} in the JSON document"),
                    line => format!("{what} at line {line} column {}", e.column()),
                }
            }
        };
        JsonError { message, is_eof: e.is_eof() }
    }
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JsonError {}

/// Like `json.Unmarshal`: `null` leaves a field at its zero value, so `T` must default
/// its missing fields.
pub(crate) fn from_json<T: DeserializeOwned>(data: &[u8]) -> Result<T, JsonError> {
    let mut v: Value = serde_json::from_slice(data)?;
    from_value(&mut v)
}

pub(crate) fn from_value<T: DeserializeOwned>(v: &mut Value) -> Result<T, JsonError> {
    remove_nulls(v);
    Ok(T::deserialize(&*v)?)
}

/// Whether `s` is a short name such as an error code, which may be shown.
pub(crate) fn is_plain_identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// `, error code: X` for the `code` of an OpenStack error, such as `{"error": {"code": 401}}`,
/// or nothing.
pub(crate) fn error_code(body: &[u8]) -> String {
    let Ok(Value::Object(body)) = serde_json::from_slice(body) else { return String::new() };
    let code = body.values().find_map(|v| match v.get("code")? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if is_plain_identifier(s) => Some(s.clone()),
        _ => None,
    });
    code.map_or_else(String::new, |c| format!(", error code: {c}"))
}
