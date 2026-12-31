//! Preparing users for serving requests.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use esm_http::client::RoundTripper;
use esm_http::httputil;
use esm_http::promauth::{Options, TlsConfig};
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, Set, Summary};

use super::super::flags;
use super::super::jwt_users::check_placeholders;
use super::super::limiter::Limiter;
use super::super::url_prefix::{LoadBalancingPolicy, UrlPrefix};
use super::{AuthConfig, UserInfo};

/// A user ready for serving requests.
pub(in super::super) struct User {
    pub info: UserInfo,
    /// Limits the number of concurrent requests of the user.
    pub limiter: Arc<Limiter>,
    pub concurrency_limit_reached: Arc<Counter>,
    pub requests: Arc<Counter>,
    pub request_errors: Arc<Counter>,
    pub backend_requests: Arc<Counter>,
    pub backend_errors: Arc<Counter>,
    pub requests_duration: Arc<Summary>,
    pub transport: Arc<dyn RoundTripper>,
}

impl User {
    /// Initializes a user which authorizes with a password or a token.
    pub fn new(mut info: UserInfo, is_jwt: bool, ms: &Set) -> Result<Self> {
        info.validate()?;
        check_placeholders(&mut info, is_jwt)?;
        info.init_urls()?;
        let labels = info.metric_labels().context("cannot parse metric_labels")?;
        Self::with_metrics(info, "vmauth_user", &labels, ms)
    }

    pub fn new_unauthorized(mut info: UserInfo, ms: &Set) -> Result<Self> {
        info.validate()?;
        check_placeholders(&mut info, false)?;
        if info.has_any_urls() {
            info.init_urls()?;
        }
        let labels = info.metric_labels().context("cannot parse metric_labels for unauthorized_user")?;
        Self::with_metrics(info, "vmauth_unauthorized_user", &labels, ms)
    }

    fn with_metrics(info: UserInfo, prefix: &str, labels: &str, ms: &Set) -> Result<Self> {
        let counter = |name: &str| ms.get_or_create_counter(&format!("{prefix}_{name}{labels}"));
        let limiter = Arc::new(Limiter::new(info.max_concurrent_requests()));
        for (name, value) in [("capacity", Limiter::capacity as fn(&Limiter) -> usize), ("current", Limiter::current)] {
            let limiter = Arc::clone(&limiter);
            let name = format!("{prefix}_concurrent_requests_{name}{labels}");
            ms.get_or_create_gauge(&name, move || value(&limiter) as f64);
        }
        Ok(User {
            requests: counter("requests_total"),
            request_errors: counter("request_errors_total"),
            backend_requests: counter("request_backend_requests_total"),
            backend_errors: counter("request_backend_errors_total"),
            requests_duration: ms.get_or_create_summary(&format!("{prefix}_request_duration_seconds{labels}")),
            concurrency_limit_reached: counter("concurrent_requests_limit_reached_total"),
            transport: new_round_tripper(&info).context("cannot initialize HTTP RoundTripper")?,
            limiter,
            info,
        })
    }

    /// Stops the checks of broken backends.
    pub fn stop_health_checks(&self) {
        let maps = self.info.url_maps.iter().map(|m| &m.url_prefix);
        for up in [&self.info.url_prefix, &self.info.default_url].into_iter().chain(maps).flatten() {
            up.stop_health_checks();
        }
    }
}

/// Zero means no limit in Go's transport.
fn idle_conn_timeout(flag: Duration) -> Duration {
    if flag.is_zero() { Duration::MAX } else { flag }
}

/// Zero means the default 2 in Go's transport, and a negative number means none.
fn max_idle_conns_per_host(flag: i64) -> usize {
    if flag == 0 { 2 } else { usize::try_from(flag).unwrap_or(0) }
}

fn new_round_tripper(info: &UserInfo) -> Result<Arc<dyn RoundTripper>> {
    let or_flag = |value: &String, flag: &String| if value.is_empty() { flag.clone() } else { value.clone() };
    let tls_config = TlsConfig {
        ca_file: or_flag(&info.tls_ca_file, flags::BACKEND_TLS_CA_FILE.get()),
        cert_file: or_flag(&info.tls_cert_file, flags::BACKEND_TLS_CERT_FILE.get()),
        key_file: or_flag(&info.tls_key_file, flags::BACKEND_TLS_KEY_FILE.get()),
        server_name: or_flag(&info.tls_server_name, flags::BACKEND_TLS_SERVER_NAME.get()),
        insecure_skip_verify: info.tls_insecure_skip_verify.unwrap_or(*flags::BACKEND_TLS_INSECURE_SKIP_VERIFY.get()),
        ..TlsConfig::default()
    };
    let options = Options { tls_config: Some(tls_config), ..Options::default() };
    let config = options.new_config().context("cannot initialize promauth.Config")?;

    let mut transport = httputil::new_transport("vmauth_backend");
    transport.response_header_timeout = Some(*flags::RESPONSE_TIMEOUT.get()).filter(|t| !t.is_zero());
    // Automatic compression must be disabled in order to fix https://github.com/VictoriaMetrics/VictoriaMetrics/issues/535
    transport.disable_compression = true;
    transport.idle_conn_timeout = idle_conn_timeout(*flags::IDLE_CONN_TIMEOUT.get());
    transport.max_idle_conns_per_host = max_idle_conns_per_host(*flags::MAX_IDLE_CONNS_PER_BACKEND.get());
    transport.max_idle_conns = transport.max_idle_conns.max(transport.max_idle_conns_per_host);
    Ok(config.new_round_tripper(transport))
}

/// Initializes the users which don't use JWT, and returns them by their auth tokens.
pub(in super::super) fn parse_auth_config_users(ac: &mut AuthConfig) -> Result<HashMap<String, Arc<User>>> {
    let mut by_auth_token: HashMap<String, Arc<User>> = HashMap::new();
    // The users with JWT are initialized by `parse_jwt_users`.
    for slot in ac.users.iter_mut().filter(|slot| slot.as_ref().is_some_and(|ui| ui.jwt.is_none())) {
        let Some(info) = slot.take() else { continue };
        let tokens = auth_tokens(&info)?;
        if let Some(old) = tokens.iter().find_map(|t| by_auth_token.get(t)) {
            // Go shows the token too.
            bail!(
                "duplicate auth token found for username={}, name={}; the previous one is set for username={}, name={}",
                Quoted(&info.username),
                Quoted(&info.name),
                Quoted(&old.info.username),
                Quoted(&old.info.name)
            );
        }
        let user = Arc::new(User::new(info, false, &ac.ms)?);
        by_auth_token.extend(tokens.into_iter().map(|t| (t, Arc::clone(&user))));
    }
    Ok(by_auth_token)
}

/// The tokens which requests of the user may have.
pub(in super::super) fn auth_tokens(info: &UserInfo) -> Result<Vec<String>> {
    let has_basic_auth = !info.username.is_empty() || !info.password.is_empty();
    if !info.auth_token.is_empty() {
        if !info.bearer_token.is_empty() {
            bail!("bearer_token cannot be specified if auth_token is set");
        }
        if has_basic_auth {
            bail!("username and password cannot be specified if auth_token is set");
        }
        return Ok(vec![auth_token(&info.auth_token)]);
    }
    if !info.bearer_token.is_empty() {
        if has_basic_auth {
            bail!("username and password cannot be specified if bearer_token is set");
        }
        // Accept the bearer token as the username of basic auth with an empty password too.
        return Ok(vec![bearer_auth_token(&info.bearer_token), basic_auth_token(&info.bearer_token, "")]);
    }
    if !info.username.is_empty() {
        return Ok(vec![basic_auth_token(&info.username, &info.password)]);
    }
    bail!("missing authorization options; bearer_token or username must be set")
}

pub(in super::super) fn auth_token(token: &str) -> String {
    format!("http_auth:{token}")
}

pub(in super::super) fn bearer_auth_token(token: &str) -> String {
    format!("http_auth:Bearer {token}")
}

pub(in super::super) fn basic_auth_token(username: &str, password: &str) -> String {
    format!("http_auth:Basic {}", STANDARD.encode(format!("{username}:{password}")))
}

/// Whether `s` matches `^[a-zA-Z_:.][a-zA-Z0-9_:.]*$`.
fn is_label_name(s: &str) -> bool {
    let is_valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.');
    s.bytes().all(is_valid) && s.bytes().next().is_some_and(|b| !b.is_ascii_digit())
}

/// The settings which `url_map` entries inherit from the user.
struct Routing<'a> {
    retry_status_codes: &'a Option<Vec<i64>>,
    load_balancing_policy: &'a str,
    merge_query_args: &'a [String],
    drop_src_path_prefix_parts: i64,
    discover_backend_ips: bool,
}

impl UrlPrefix {
    fn configure(&mut self, r: &Routing) -> Result<()> {
        self.sanitize_and_initialize()?;
        self.retry_status_codes.clone_from(r.retry_status_codes);
        self.drop_src_path_prefix_parts = r.drop_src_path_prefix_parts;
        self.discover_backend_ips = r.discover_backend_ips;
        self.load_balancing_policy = LoadBalancingPolicy::parse(r.load_balancing_policy)?;
        self.merge_query_args = r.merge_query_args.to_vec();
        Ok(())
    }
}

fn first_non_empty<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

impl UserInfo {
    pub fn max_concurrent_requests(&self) -> usize {
        let configured = Some(self.max_concurrent_requests).filter(|&n| n > 0);
        let limit = configured.unwrap_or(*flags::MAX_CONCURRENT_PER_USER_REQUESTS.get());
        usize::try_from(limit).unwrap_or(0)
    }

    /// The labels for the metrics of the user, or `""`.
    pub fn metric_labels(&self) -> Result<String> {
        let name = self.name();
        if name.is_empty() && self.metric_labels.is_empty() {
            return Ok(String::new());
        }
        let mut labels = Vec::with_capacity(self.metric_labels.len() + 1);
        if !name.is_empty() {
            labels.push(format!("username={}", Quoted(&name)));
        }
        for (k, v) in &self.metric_labels {
            if !is_label_name(k) {
                bail!(
                    "incorrect label name={}, it must match regex=\"^[a-zA-Z_:.][a-zA-Z0-9_:.]*$\" for user={}",
                    Quoted(k),
                    Quoted(&name)
                );
            }
            labels.push(format!("{k}={}", Quoted(v)));
        }
        labels.sort();
        Ok(format!("{{{}}}", labels.join(",")))
    }

    pub fn init_urls(&mut self) -> Result<()> {
        let default_codes = flags::DEFAULT_RETRY_STATUS_CODES.get().values();
        let default_codes = (!default_codes.is_empty()).then(|| default_codes.to_vec());
        let default_args = &flags::DEFAULT_MERGE_QUERY_ARGS.get().0;
        let routing = Routing {
            retry_status_codes: if self.retry_status_codes.is_some() {
                &self.retry_status_codes
            } else {
                &default_codes
            },
            load_balancing_policy: first_non_empty(
                &self.load_balancing_policy,
                flags::DEFAULT_LOAD_BALANCING_POLICY.get(),
            ),
            merge_query_args: if self.merge_query_args.is_empty() { default_args } else { &self.merge_query_args },
            drop_src_path_prefix_parts: self.drop_src_path_prefix_parts.unwrap_or(0),
            discover_backend_ips: self.discover_backend_ips.unwrap_or(*flags::DISCOVER_BACKEND_IPS_GLOBAL.get()),
        };
        if let Some(up) = &mut self.url_prefix {
            up.configure(&routing)?;
        }
        if let Some(up) = &mut self.default_url {
            up.sanitize_and_initialize()?;
        }
        for m in &mut self.url_maps {
            m.check_sources()?;
            let Some(up) = &mut m.url_prefix else { bail!("missing `url_prefix` in `url_map`") };
            up.configure(&Routing {
                retry_status_codes: if m.retry_status_codes.is_some() {
                    &m.retry_status_codes
                } else {
                    routing.retry_status_codes
                },
                load_balancing_policy: first_non_empty(&m.load_balancing_policy, routing.load_balancing_policy),
                merge_query_args: if m.merge_query_args.is_empty() {
                    routing.merge_query_args
                } else {
                    &m.merge_query_args
                },
                drop_src_path_prefix_parts: m.drop_src_path_prefix_parts.unwrap_or(routing.drop_src_path_prefix_parts),
                discover_backend_ips: m.discover_backend_ips.unwrap_or(routing.discover_backend_ips),
            })?;
        }
        if self.url_maps.is_empty() && self.url_prefix.is_none() {
            bail!("missing `url_prefix` or `url_map`");
        }
        Ok(())
    }
}

impl super::UrlMap {
    fn check_sources(&self) -> Result<()> {
        let has_no_sources = self.src_paths.is_empty()
            && self.src_hosts.is_empty()
            && self.src_query_args.is_empty()
            && self.src_headers.is_empty();
        if has_no_sources && !self.deny_paths.is_empty() {
            bail!(
                "`deny_paths` cannot be used without at least one of `src_paths`, `src_hosts`, `src_query_args` or `src_headers` in `url_map`"
            );
        }
        if has_no_sources {
            bail!("missing `src_paths`, `src_hosts`, `src_query_args` and `src_headers` in `url_map`");
        }
        if self.src_query_args_match_all && self.src_query_args.is_empty() {
            bail!("`src_query_args_match_all` cannot be used without `src_query_args` in `url_map`");
        }
        if self.src_headers_match_all && self.src_headers.is_empty() {
            bail!("`src_headers_match_all` cannot be used without `src_headers` in `url_map`");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_connection_flags_like_go() {
        assert_eq!(idle_conn_timeout(Duration::ZERO), Duration::MAX);
        assert_eq!(idle_conn_timeout(Duration::from_secs(5)), Duration::from_secs(5));
        assert_eq!([0, 100, -1].map(max_idle_conns_per_host), [2, 100, 0]);
    }
}
