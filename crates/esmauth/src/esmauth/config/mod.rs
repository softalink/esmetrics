//! The auth config: `auth_config.go`.
mod init;
mod types;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_auth_lib::jwt::VmAccessClaim;
use esm_runtime::envtemplate;
use esm_runtime::metrics::Set;
use yaml_rust2::Yaml;

pub(super) use init::{User, basic_auth_token, parse_auth_config_users};
#[cfg(test)]
pub(super) use init::{auth_token, bearer_auth_token};
pub(super) use types::{Header, HeadersConf, QueryArg, Regex, quote_meta};

use super::jwt_users::JwtConfig;
use super::sso::SsoConfig;
use super::url_prefix::UrlPrefix;
use super::yaml;
use types::{check_null_items, items};

/// The parsed `-auth.config`.
#[derive(Default)]
pub(super) struct AuthConfig {
    /// Users which aren't initialized yet.
    pub users: Vec<Option<UserInfo>>,
    pub unauthorized_user: Option<Arc<User>>,
    pub sso: Vec<Option<SsoConfig>>,
    /// The metrics of the users.
    pub ms: Arc<Set>,
}

/// The config of a user.
#[derive(Default, PartialEq)]
pub(super) struct UserInfo {
    pub name: String,
    pub bearer_token: String,
    pub jwt: Option<JwtConfig>,
    pub auth_token: String,
    pub username: String,
    pub password: String,
    pub url_prefix: Option<UrlPrefix>,
    pub discover_backend_ips: Option<bool>,
    pub url_maps: Vec<UrlMap>,
    pub dump_request_on_errors: bool,
    pub headers_conf: HeadersConf,
    pub max_concurrent_requests: i64,
    pub default_url: Option<UrlPrefix>,
    pub retry_status_codes: Option<Vec<i64>>,
    pub load_balancing_policy: String,
    pub merge_query_args: Vec<String>,
    pub drop_src_path_prefix_parts: Option<i64>,
    pub tls_ca_file: String,
    pub tls_cert_file: String,
    pub tls_key_file: String,
    pub tls_server_name: String,
    pub tls_insecure_skip_verify: Option<bool>,
    pub metric_labels: BTreeMap<String, String>,
    pub access_log: Option<AccessLog>,
}

/// The settings of the access log.
#[derive(Default, PartialEq)]
pub(super) struct AccessLog {
    /// Responses with these status codes aren't logged.
    pub skip_status_codes: Vec<i64>,
    /// The request headers to log.
    pub headers: Vec<String>,
}

/// A mapping from requests to backends.
#[derive(Default, PartialEq)]
pub(super) struct UrlMap {
    /// Must match the request path.
    pub src_paths: Vec<Regex>,
    /// Must not match the request path.
    pub deny_paths: Vec<Regex>,
    /// Must match the `Host` of the request.
    pub src_hosts: Vec<Regex>,
    pub src_query_args: Vec<QueryArg>,
    /// Whether all of `src_query_args` must match instead of any of them.
    pub src_query_args_match_all: bool,
    pub src_headers: Vec<Header>,
    /// Whether all of `src_headers` must match instead of any of them.
    pub src_headers_match_all: bool,
    pub url_prefix: Option<UrlPrefix>,
    pub discover_backend_ips: Option<bool>,
    pub headers_conf: HeadersConf,
    pub retry_status_codes: Option<Vec<i64>>,
    pub load_balancing_policy: String,
    pub merge_query_args: Vec<String>,
    pub drop_src_path_prefix_parts: Option<i64>,
    pub null_field: Option<&'static str>,
}

impl AccessLog {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut out = Self::default();
        yaml::fill(v, "main.AccessLog", |key, v| {
            match key {
                "filters" => yaml::fill(v, "main.AccessLogFilters", |key, v| {
                    if key == "skip_status_codes" {
                        out.skip_status_codes = yaml::int_list(v)?;
                    }
                    Ok(key == "skip_status_codes")
                })?,
                "headers" => out.headers = yaml::string_list(v)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(out)
    }
}

impl UrlMap {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut out = Self::default();
        const REGEXS: &str = "[]*main.Regex";
        yaml::fill(v, "main.URLMap", |key, v| {
            let null = &mut out.null_field;
            match key {
                "src_paths" => out.src_paths = items(v, REGEXS, "src_paths", null, Regex::from_yaml)?,
                "deny_paths" => out.deny_paths = items(v, REGEXS, "deny_paths", null, Regex::from_yaml)?,
                "src_hosts" => out.src_hosts = items(v, REGEXS, "src_hosts", null, Regex::from_yaml)?,
                "src_query_args" => {
                    out.src_query_args = items(v, "[]*main.QueryArg", "src_query_args", null, QueryArg::from_yaml)?;
                }
                "src_query_args_match_all" => out.src_query_args_match_all = yaml::boolean(v)?,
                "src_headers" => {
                    out.src_headers = items(v, "[]*main.Header", "src_headers", null, Header::from_yaml)?;
                }
                "src_headers_match_all" => out.src_headers_match_all = yaml::boolean(v)?,
                "url_prefix" => out.url_prefix = yaml::optional(v, UrlPrefix::from_yaml)?,
                "discover_backend_ips" => out.discover_backend_ips = yaml::optional(v, yaml::boolean)?,
                "retry_status_codes" => out.retry_status_codes = yaml::optional(v, yaml::int_list)?,
                "load_balancing_policy" => out.load_balancing_policy = yaml::string(v)?,
                "merge_query_args" => out.merge_query_args = yaml::string_list(v)?,
                "drop_src_path_prefix_parts" => out.drop_src_path_prefix_parts = yaml::optional(v, yaml::int)?,
                _ => return out.headers_conf.set_yaml_field(key, v),
            }
            Ok(true)
        })?;
        Ok(out)
    }

    fn validate(&self) -> Result<()> {
        check_null_items(self.null_field)?;
        self.headers_conf.validate()
    }
}

impl UserInfo {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut out = Self::default();
        yaml::fill(v, "main.UserInfo", |key, v| {
            match key {
                "name" => out.name = yaml::string(v)?,
                "bearer_token" => out.bearer_token = yaml::string(v)?,
                "jwt" => out.jwt = yaml::optional(v, JwtConfig::from_yaml)?,
                "auth_token" => out.auth_token = yaml::string(v)?,
                "username" => out.username = yaml::string(v)?,
                "password" => out.password = yaml::string(v)?,
                "url_prefix" => out.url_prefix = yaml::optional(v, UrlPrefix::from_yaml)?,
                "discover_backend_ips" => out.discover_backend_ips = yaml::optional(v, yaml::boolean)?,
                "url_map" => {
                    out.url_maps =
                        yaml::list(v, "[]main.URLMap")?.iter().map(UrlMap::from_yaml).collect::<Result<_>>()?;
                }
                "dump_request_on_errors" => out.dump_request_on_errors = yaml::boolean(v)?,
                "max_concurrent_requests" => out.max_concurrent_requests = yaml::int(v)?,
                "default_url" => out.default_url = yaml::optional(v, UrlPrefix::from_yaml)?,
                "retry_status_codes" => out.retry_status_codes = yaml::optional(v, yaml::int_list)?,
                "load_balancing_policy" => out.load_balancing_policy = yaml::string(v)?,
                "merge_query_args" => out.merge_query_args = yaml::string_list(v)?,
                "drop_src_path_prefix_parts" => out.drop_src_path_prefix_parts = yaml::optional(v, yaml::int)?,
                "tls_ca_file" => out.tls_ca_file = yaml::string(v)?,
                "tls_cert_file" => out.tls_cert_file = yaml::string(v)?,
                "tls_key_file" => out.tls_key_file = yaml::string(v)?,
                "tls_server_name" => out.tls_server_name = yaml::string(v)?,
                "tls_insecure_skip_verify" => out.tls_insecure_skip_verify = yaml::optional(v, yaml::boolean)?,
                "metric_labels" => out.metric_labels = yaml::string_map(v)?,
                "access_log" => out.access_log = yaml::optional(v, AccessLog::from_yaml)?,
                _ => return out.headers_conf.set_yaml_field(key, v),
            }
            Ok(true)
        })?;
        Ok(out)
    }

    /// Checks that the lists hold no null entries.
    pub fn validate(&self) -> Result<()> {
        self.headers_conf.validate()?;
        for (i, m) in self.url_maps.iter().enumerate() {
            m.validate().with_context(|| format!("url_map.{i}"))?;
        }
        Ok(())
    }

    /// Whether the user has at least one backend. Only `unauthorized_user` may have none.
    pub fn has_any_urls(&self) -> bool {
        self.url_prefix.is_some() || !self.url_maps.is_empty() || self.default_url.is_some()
    }

    /// The name for messages and metrics; `""` for the unauthorized user.
    pub fn name(&self) -> String {
        let hash = |token: &str| xxhash_rust::xxh64::xxh64(token.as_bytes(), 0);
        if !self.name.is_empty() {
            self.name.clone()
        } else if !self.username.is_empty() {
            self.username.clone()
        } else if !self.bearer_token.is_empty() {
            format!("bearer_token:hash:{:016X}", hash(&self.bearer_token))
        } else if !self.auth_token.is_empty() {
            format!("auth_token:hash:{:016X}", hash(&self.auth_token))
        } else if self.jwt.is_some() {
            "jwt".to_owned()
        } else {
            String::new()
        }
    }
}

/// The default permissions of tokens without the `vm_access` claim.
pub(super) fn vm_access_claim_from_yaml(v: &Yaml) -> Result<VmAccessClaim> {
    let mut out = VmAccessClaim::default();
    yaml::fill(v, "jwt.VMAccessClaim", |key, v| {
        match key {
            "metrics_extra_filters" => out.metrics_extra_filters = yaml::string_list(v)?,
            "metrics_extra_labels" => out.metrics_extra_labels = yaml::string_list(v)?,
            "logs_extra_filters" => out.logs_extra_filters = yaml::string_list(v)?,
            "logs_extra_stream_filters" => out.logs_extra_stream_filters = yaml::string_list(v)?,
            "metrics_account_id" => out.metrics_account_id = yaml::uint32(v)?,
            "metrics_project_id" => out.metrics_project_id = yaml::uint32(v)?,
            "logs_account_id" => out.logs_account_id = yaml::uint32(v)?,
            "logs_project_id" => out.logs_project_id = yaml::uint32(v)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(out)
}

/// Parses the config and initializes `unauthorized_user`. The other users are left to
/// [`parse_auth_config_users`] and `parse_jwt_users`.
pub(super) fn parse_auth_config(data: &[u8]) -> Result<AuthConfig> {
    let data = envtemplate::replace_bytes(data);
    let mut ac = AuthConfig::default();
    let mut unauthorized_user = None;
    let decode = |v: &Yaml| {
        yaml::fill(v, "main.AuthConfig", |key, v| {
            match key {
                "users" => {
                    let users = yaml::list(v, "[]main.UserInfo")?.iter();
                    ac.users = users.map(|v| UserInfo::from_yaml(v).map(Some)).collect::<Result<_>>()?;
                }
                "unauthorized_user" => unauthorized_user = yaml::optional(v, UserInfo::from_yaml)?,
                "sso" => {
                    let configs = yaml::list(v, "[]*main.ssoConfig")?.iter();
                    ac.sso = configs.map(|v| yaml::optional(v, SsoConfig::from_yaml)).collect::<Result<_>>()?;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })
    };
    std::str::from_utf8(&data)
        .map_err(|_| anyhow::anyhow!("yaml: invalid UTF-8"))
        .and_then(|data| yaml::unmarshal(data, decode))
        .context("cannot unmarshal AuthConfig data")?;

    if let Some(ui) = unauthorized_user {
        let forbidden = [
            ("username", !ui.username.is_empty()),
            ("password", !ui.password.is_empty()),
            ("bearer_token", !ui.bearer_token.is_empty()),
            ("jwt", ui.jwt.is_some()),
            ("auth_token", !ui.auth_token.is_empty()),
            ("name", !ui.name.is_empty()),
        ];
        if let Some((field, _)) = forbidden.iter().find(|(_, is_set)| *is_set) {
            bail!("field {field} can't be specified for unauthorized_user section");
        }
        ac.unauthorized_user = Some(Arc::new(User::new_unauthorized(ui, &ac.ms)?));
    }
    Ok(ac)
}

#[cfg(test)]
pub(super) mod tests;
