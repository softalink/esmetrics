//! Single sign-on in browsers with the OIDC authorization code flow: `sso.go`.
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use esm_http::cookie::{self, SetCookie};
use esm_http::headers::Headers;
use esm_http::httpserver::{Request, ResponseWriter, get_path_prefix};
use esm_http::url::{Url, Values};
use esm_runtime::gofmt::Quoted;
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::{clock, redact, throttled_errorf, throttled_warnf};
use esm_util::regexutil::{self, CompiledRegex};
use esm_util::timeutil::parse_go_duration;
use hmac::{Hmac, Mac};
use rand::TryRngCore;
use sha2::{Digest, Sha256};
use yaml_rust2::Yaml;

use super::config::{AuthConfig, Regex};
use super::limiter::Context;
use super::oidc::{CodeExchange, OidcProviderMetadata, Slot, exchange_code_for_id_token, validate_id_token};
use super::proxy::Gateway;
use super::sso_page::{error_page, login_page};
use super::target_url::clean_path;
use super::yaml;

pub(super) const SSO_COOKIE_NAME: &str = "_vmauth_sso";
const CSRF_COOKIE_NAME: &str = "_vmauth_sso_csrf";
const CSRF_COOKIE_TTL_SECS: i64 = 10 * 60;
const DEFAULT_SESSION_NANOS: i64 = 10 * 60 * 1_000_000_000;

static SSO_LOGGER: LazyLock<Arc<LogThrottler>> = LazyLock::new(|| with_throttler("sso", Duration::from_secs(5)));

/// The parameters of the authentication request controlled by vmauth.
/// Overriding them would break the code flow or its CSRF and replay protection.
pub(super) const RESERVED_AUTH_PARAMS: [&str; 6] =
    ["response_type", "client_id", "redirect_uri", "scope", "nonce", "state"];

/// The SSO configuration of the matching hosts.
#[derive(Default)]
pub(super) struct SsoConfig {
    pub src_host: Option<Regex>,
    pub oidc: Option<SsoOidcConfig>,
}

/// The OpenID Connect configuration for SSO.
#[derive(Default)]
pub(super) struct SsoOidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    /// Signs the short-lived CSRF cookie of the authorization flow. The identity provider never gets it.
    pub cookie_secret: String,
    /// Disables the `Secure` flag of cookies and uses `http` for redirect URIs. It is for access to vmauth
    /// over plain HTTP, but not for a proxy with TLS in front of it.
    pub insecure: bool,
    pub scopes: Vec<String>,
    pub session_duration: String,
    /// The limit on the lifetime of the session cookie; 0 leaves the expiration of the token.
    pub session_nanos: i64,
    /// Where users go after the login if the URL of their request isn't a safe path.
    pub default_redirect_url: String,
    /// Additional parameters of the authentication request.
    pub auth_params: BTreeMap<String, String>,
    pub metadata: Slot<OidcProviderMetadata>,
}

impl SsoConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut out = Self::default();
        yaml::fill(v, "main.ssoConfig", |key, v| {
            match key {
                "src_host" => out.src_host = yaml::optional(v, Regex::from_yaml)?,
                "oidc" => out.oidc = yaml::optional(v, SsoOidcConfig::from_yaml)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(out)
    }

    fn normalize(&mut self) -> Result<()> {
        if self.src_host.is_none() {
            bail!("src_host is required");
        }
        self.oidc.as_mut().context("oidc is required")?.normalize()
    }
}

/// Validates and initializes all the SSO configs.
pub(super) fn normalize_sso_configs(configs: &mut [Option<SsoConfig>]) -> Result<()> {
    for (i, config) in configs.iter_mut().enumerate() {
        let result = config.as_mut().context("empty sso config provided").and_then(SsoConfig::normalize);
        result.with_context(|| format!("sso.{i}"))?;
    }
    Ok(())
}

impl SsoOidcConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut out = Self::default();
        yaml::fill(v, "main.ssoOIDCConfig", |key, v| {
            match key {
                "issuer" => out.issuer = yaml::string(v)?,
                "client_id" => out.client_id = yaml::string(v)?,
                "client_secret" => out.client_secret = yaml::string(v)?,
                "cookie_secret" => out.cookie_secret = yaml::string(v)?,
                "insecure" => out.insecure = yaml::boolean(v)?,
                "scopes" => out.scopes = yaml::string_list(v)?,
                "session_duration" => out.session_duration = yaml::string(v)?,
                "default_redirect_url" => out.default_redirect_url = yaml::string(v)?,
                "auth_params" => out.auth_params = yaml::string_map(v)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(out)
    }

    fn normalize(&mut self) -> Result<()> {
        if self.issuer.is_empty() {
            bail!("oidc.issuer is required");
        }
        let Ok(issuer) = Url::parse(&self.issuer) else { bail!("oidc.issuer must be a valid URL") };
        if issuer.scheme != "https" && issuer.scheme != "http" {
            bail!("oidc.issuer must have http or https scheme");
        }
        if self.client_id.is_empty() {
            bail!("oidc.client_id is required");
        }
        if self.client_secret.is_empty() {
            bail!("oidc.client_secret is required");
        }
        if self.cookie_secret.len() < 16 {
            bail!("oidc.cookie_secret must be at least 16 characters long");
        }
        // openid scope MUST be present per
        // https://openid.net/specs/openid-connect-core-1_0.html#AuthRequestValidation
        if !self.scopes.iter().any(|s| s == "openid") {
            self.scopes.insert(0, "openid".to_owned());
        }
        self.session_nanos = if self.session_duration.is_empty() {
            DEFAULT_SESSION_NANOS
        } else {
            parse_go_duration(&self.session_duration).context("oidc.session_duration")?
        };
        if self.session_nanos < 0 {
            bail!("oidc.session_duration must not be negative");
        }
        for name in self.auth_params.keys() {
            if name.is_empty() {
                bail!("oidc.auth_params must not contain empty keys");
            }
            if RESERVED_AUTH_PARAMS.contains(&name.as_str()) {
                bail!("oidc.auth_params must not override {}; it is set by esmauth", Quoted(name));
            }
        }
        Ok(())
    }

    /// How long the session cookie lives, for a token which expires at the given Unix time.
    pub fn session_duration(&self, token_expires_at: i64) -> Duration {
        let left = token_expires_at.saturating_mul(1_000_000_000).saturating_sub(clock::now_nanos());
        let nanos = if self.session_nanos > 0 { left.min(self.session_nanos) } else { left };
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(0))
    }

    /// The redirect URL for the current request. The host must match `src_host` already.
    pub fn callback_url(&self, host: &str) -> String {
        let scheme = if self.insecure { "http" } else { "https" };
        format!("{scheme}://{host}{}", with_path_prefix("/_vmauth/sso/callback"))
    }

    /// The URL of the authentication request. The query of the endpoint is retained, as required by
    /// <https://datatracker.ietf.org/doc/html/rfc6749#section-3.1>. The parameters set by vmauth override it, so
    /// the discovery document can't inject them.
    /// See <https://openid.net/specs/openid-connect-core-1_0.html#AuthRequest>.
    pub fn authentication_url(&self, endpoint: &str, callback: &str, nonce_hash: &str, state: &str) -> Result<String> {
        let shown = redact::url(endpoint);
        let mut url =
            Url::parse(endpoint).with_context(|| format!("cannot parse authorization_endpoint {}", Quoted(&shown)))?;
        let mut params = Values::default();
        params
            .parse_into(&url.raw_query)
            .with_context(|| format!("cannot parse query of authorization_endpoint {}", Quoted(&shown)))?;
        for (name, value) in &self.auth_params {
            params.set(name, value);
        }
        params.set("response_type", "code");
        params.set("client_id", &self.client_id);
        params.set("redirect_uri", callback);
        params.set("scope", &self.scopes.join(" "));
        params.set("nonce", nonce_hash);
        params.set("state", state);
        url.raw_query = params.encode();
        Ok(url.to_string())
    }

    /// Returns `redirect` if it is a safe relative path, which prevents open redirects. Otherwise returns the default.
    pub fn redirect_url<'a>(&'a self, redirect: &'a str) -> &'a str {
        /// Matches `//`, `/\` and both of these with whitespace in between (eg `/ /` or `/ \`).
        /// Copied from oauth2-proxy
        /// <https://github.com/oauth2-proxy/oauth2-proxy/blob/6420aae79003dfb47885018856dd524342367dfc/pkg/app/redirect/validator.go#L16>
        static INVALID: LazyLock<Option<CompiledRegex>> =
            LazyLock::new(|| regexutil::compile(r"[/\\](?:[\s\v]*|\.{1,2})[/\\]").ok());
        let is_safe = redirect.starts_with('/')
            && !redirect.starts_with("//")
            && INVALID.as_ref().is_some_and(|re| !re.is_match(redirect));
        match self.default_redirect_url.as_str() {
            _ if is_safe => redirect,
            "" => "/",
            default => default,
        }
    }
}

/// The SSO config for the host of a request.
pub(super) fn sso_config_for_host<'a>(ac: &'a AuthConfig, host: &str) -> Option<&'a SsoOidcConfig> {
    let configs = ac.sso.iter().flatten();
    configs.filter(|c| c.src_host.as_ref().is_some_and(|re| re.is_match(host))).find_map(|c| c.oidc.as_ref())
}

/// Prepends `-http.pathPrefix`, which browsers see in cookie paths and redirect URLs.
fn with_path_prefix(path: &str) -> String {
    let prefix = get_path_prefix();
    format!("{}{path}", prefix.strip_suffix('/').unwrap_or(&prefix))
}

/// A random string of 32 bytes in base64url.
fn random_string() -> Result<String> {
    let mut raw = [0; 32];
    rand::rngs::OsRng.try_fill_bytes(&mut raw).context("cannot generate random string")?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

/// Only the hash of the nonce goes to the identity provider.
fn hash_nonce(nonce: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(nonce))
}

fn csrf_mac(payload: &str, cookie_secret: &str) -> Hmac<Sha256> {
    assert!(!cookie_secret.is_empty(), "BUG: cookie_secret cannot be empty");
    // HMAC takes keys of any length.
    let mac = Hmac::<Sha256>::new_from_slice(cookie_secret.as_bytes());
    let mut mac = mac.unwrap_or_else(|_| unreachable!("BUG: HMAC rejected its key"));
    mac.update(payload.as_bytes());
    mac
}

/// The value of the CSRF cookie, which carries the nonce, the state and the URL the user was trying to reach.
///
/// Format: `base64url(nonce ":" state ":" redirect_url) "." base64url(HMAC-SHA256(cookie_secret, payload))`
///
/// The nonce and the state are base64url without colons, so the first two colons are unambiguous.
pub(super) fn sign_csrf_cookie(nonce: &str, state: &str, redirect_url: &str, cookie_secret: &str) -> String {
    assert!(!nonce.is_empty(), "BUG: nonce cannot be empty");
    assert!(!state.is_empty(), "BUG: state cannot be empty");
    let payload = URL_SAFE_NO_PAD.encode(format!("{nonce}:{state}:{redirect_url}"));
    let signature = URL_SAFE_NO_PAD.encode(csrf_mac(&payload, cookie_secret).finalize().into_bytes());
    format!("{payload}.{signature}")
}

/// The content of the CSRF cookie.
#[derive(Debug)]
pub(super) struct CsrfCookie {
    pub nonce: String,
    pub state: String,
    pub redirect_url: String,
}

/// Verifies the signature of a CSRF cookie and returns its content.
pub(super) fn verify_csrf_cookie(value: &str, cookie_secret: &str) -> Result<CsrfCookie> {
    let Some((payload, signature)) = value.rsplit_once('.') else { bail!("invalid CSRF cookie: missing separator") };
    let mac = csrf_mac(payload, cookie_secret);
    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap_or_default();
    if mac.verify_slice(&signature).is_err() {
        bail!("CSRF cookie signature mismatch");
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload).context("cannot decode CSRF cookie payload")?;
    let decoded = String::from_utf8_lossy(&decoded);
    let mut parts = decoded.splitn(3, ':').map(str::to_owned);
    let (Some(nonce), Some(state), Some(redirect_url)) = (parts.next(), parts.next(), parts.next()) else {
        bail!("invalid CSRF cookie payload format");
    };
    Ok(CsrfCookie { nonce, state, redirect_url })
}

/// Login and callback pages must not be cached, because they contain CSRF tokens and auth state that are valid for a
/// single flow. The headers are those of oauth2-proxy:
/// <https://github.com/oauth2-proxy/oauth2-proxy/blob/33c2eb92dea78204f7a18bc2dfdbccc220f39257/oauthproxy.go#L1089>
fn set_no_cache_headers(w: &mut ResponseWriter) {
    w.set_header("Content-Type", "text/html; charset=utf-8");
    w.set_header("Cache-Control", "no-cache, no-store, must-revalidate, max-age=0");
    w.set_header("Expires", "Thu, 01 Jan 1970 00:00:00 GMT");
    w.set_header("X-Accel-Expires", "0");
}

fn write_page(w: &mut ResponseWriter, status: u16, page: &str) {
    set_no_cache_headers(w);
    w.write_header(status);
    // The client may be gone.
    let _ = w.write_all(page.as_bytes());
}

fn write_error_page(w: &mut ResponseWriter, status: u16, code: &str, description: &str, retry_url: &str) {
    write_page(w, status, &error_page(code, description, &with_path_prefix(retry_url)));
}

/// Go's `http.Redirect` with status 302.
fn redirect(w: &mut ResponseWriter, r: &Request, url: &str) {
    let mut url = url.to_owned();
    if Url::parse(&url).is_ok_and(|u| u.scheme.is_empty() && u.host.is_empty()) {
        if !url.starts_with('/') {
            // Makes a relative path absolute.
            let dir = r.url.path.rfind('/').map_or("/", |i| &r.url.path[..=i]);
            url.insert_str(0, dir);
        }
        let (path, query) = url.split_at(url.find('?').unwrap_or(url.len()));
        let mut path_only = clean_path(path);
        if path.ends_with('/') && !path_only.ends_with('/') {
            path_only.push('/');
        }
        url = path_only + query;
    }
    let had_type = w.headers().contains("Content-Type");
    let mut location = String::with_capacity(url.len());
    for b in url.bytes() {
        match b {
            0..0x80 => location.push(char::from(b)),
            _ => location += &format!("%{b:x}"),
        }
    }
    w.set_header("Location", &location);
    let has_body = !had_type && matches!(r.method.as_str(), "GET" | "HEAD");
    if has_body {
        w.set_header("Content-Type", "text/html; charset=utf-8");
    }
    w.write_header(302);
    if has_body && r.method == "GET" {
        let escaped = url.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;");
        let _ = write!(w, "<a href=\"{}\">Found</a>.\n\n", escaped.replace('\'', "&#39;"));
    }
}

/// The SSO session cookie, or `""`.
pub(super) fn sso_token<'a>(ac: &AuthConfig, headers: &'a Headers) -> &'a str {
    if ac.sso.is_empty() { "" } else { cookie::get(headers, SSO_COOKIE_NAME).unwrap_or("") }
}

/// Shows the login page for the requests which can show it. `denied` tells that the request has a session cookie which
/// doesn't match any user, so the user knows that their identity was recognized but not authorized.
///
/// Other methods aren't handled, so that the body of the request isn't silently discarded.
pub(super) fn process_sso_login(w: &mut ResponseWriter, r: &Request, ac: &AuthConfig, denied: bool) -> bool {
    if r.method != "GET" && r.method != "HEAD" {
        return false;
    }
    let Some(oidc) = sso_config_for_host(ac, &r.host) else { return false };
    let uri = r.url.request_uri();
    let mut params = Values::default();
    params.set("redirect", oidc.redirect_url(&uri));
    let auth_url = format!("{}?{}", with_path_prefix("/_vmauth/sso/start"), params.encode());
    // The status lets programmatic clients distinguish both cases from a successful response.
    if denied {
        write_page(w, 403, &login_page(&auth_url, "Access Denied"));
    } else {
        write_page(w, 401, &login_page(&auth_url, ""));
    }
    true
}

const IDP_UNAVAILABLE: &str = "Identity Provider is not available, try again later";
const NOT_CONFIGURED: &str = "SSO not configured for this host";

impl Gateway {
    /// Handles `/_vmauth/sso/start`, the target of the login link: sets the CSRF cookie and redirects to the identity
    /// provider.
    pub(super) fn process_sso_start(&self, w: &mut ResponseWriter, r: &Request) {
        if r.method != "GET" && r.method != "HEAD" {
            w.write_header(405);
            return;
        }
        let Ok(_permit) = self.begin_concurrency_limit(&Context::without_timeout(r.canceler())) else {
            w.write_header(429);
            return;
        };
        let state = self.state();
        let Some(oidc) = sso_config_for_host(&state.ac, &r.host) else {
            write_error_page(w, 401, NOT_CONFIGURED, "", "/");
            return;
        };
        let query = r.query();
        let redirect_url = oidc.redirect_url(query.get("redirect"));
        let Some(metadata) = oidc.metadata.read().clone() else {
            write_error_page(w, 503, IDP_UNAVAILABLE, "", redirect_url);
            return;
        };
        match start_flow(oidc, &metadata, &r.host, redirect_url) {
            Ok((cookie, auth_url)) => {
                w.headers_mut().add("Set-Cookie", &cookie);
                set_no_cache_headers(w);
                redirect(w, r, &auth_url);
            }
            Err(err) => {
                let issuer = redact::url(&oidc.issuer);
                throttled_errorf!(SSO_LOGGER, "SSO start at host {} (IdP {}) failed to {:#}", r.host, issuer, err);
                write_error_page(w, 500, "Internal Server Error", "", redirect_url);
            }
        }
    }

    /// Handles `/_vmauth/sso/callback`, where the identity provider sends the browser with the authorization code.
    pub(super) fn process_sso_callback(&self, w: &mut ResponseWriter, r: &Request) {
        let Ok(_permit) = self.begin_concurrency_limit(&Context::without_timeout(r.canceler())) else {
            w.write_header(429);
            return;
        };
        let state = self.state();
        let Some(oidc) = sso_config_for_host(&state.ac, &r.host) else {
            write_error_page(w, 401, NOT_CONFIGURED, "", "/");
            return;
        };
        let Some(metadata) = oidc.metadata.read().clone() else {
            write_error_page(w, 503, IDP_UNAVAILABLE, "", "/");
            return;
        };
        // The CSRF cookie binds this callback to the browser session that initiated the flow.
        let Some(csrf) = cookie::get(&r.headers, CSRF_COOKIE_NAME) else {
            write_error_page(w, 400, "Missing CSRF Cookie", "", "/");
            return;
        };
        // Clear the CSRF cookie immediately so it cannot be replayed.
        w.headers_mut().add("Set-Cookie", &csrf_set_cookie("", -1, !oidc.insecure));

        let warn = |message: &str| {
            let issuer = redact::url(&oidc.issuer);
            throttled_warnf!(SSO_LOGGER, "SSO callback at host {} (IdP {}) failed{}", r.host, issuer, message);
        };
        let csrf = match verify_csrf_cookie(csrf, &oidc.cookie_secret) {
            Ok(csrf) => csrf,
            Err(err) => {
                warn(&format!(": invalid CSRF cookie: {err:#}"));
                write_error_page(w, 400, "Invalid CSRF Cookie", "", "/");
                return;
            }
        };
        let redirect_url = oidc.redirect_url(&csrf.redirect_url);
        match finish_flow(oidc, &metadata, r, &csrf) {
            Ok((id_token, expires_at)) => {
                let max_age = i64::try_from(oidc.session_duration(expires_at).as_secs()).unwrap_or(i64::MAX);
                let secure = !oidc.insecure;
                let cookie = SetCookie { name: SSO_COOKIE_NAME, value: &id_token, path: "/", max_age, secure };
                w.headers_mut().add("Set-Cookie", &cookie.to_string());
                redirect(w, r, &with_path_prefix(redirect_url));
            }
            Err(e) => {
                warn(&e.log);
                write_error_page(w, e.status, &e.code, &e.description, redirect_url);
            }
        }
    }
}

fn csrf_set_cookie(value: &str, max_age: i64, secure: bool) -> String {
    let path = with_path_prefix("/_vmauth/sso/");
    SetCookie { name: CSRF_COOKIE_NAME, value, path: &path, max_age, secure }.to_string()
}

/// Returns the CSRF cookie and the URL of the authentication request. The error continues "failed to".
fn start_flow(
    oidc: &SsoOidcConfig,
    metadata: &OidcProviderMetadata,
    host: &str,
    redirect_url: &str,
) -> Result<(String, String)> {
    // Nonce binds the id_token to this session (replay protection).
    // https://openid.net/specs/openid-connect-core-1_0.html#NonceNotes
    let nonce = random_string().context("generate nonce")?;
    // State binds the authorization response to this request (CSRF protection).
    // State should differ from nonce as per OIDC best practices.
    // https://openid.net/specs/openid-connect-core-1_0.html#AuthRequest
    let state = random_string().context("generate state")?;
    // The raw nonce never leaves the browser; only its hash is sent to the identity provider.
    let auth_url = oidc
        .authentication_url(&metadata.authorization_endpoint, &oidc.callback_url(host), &hash_nonce(&nonce), &state)
        .context("build authentication URL")?;
    let cookie = sign_csrf_cookie(&nonce, &state, redirect_url, &oidc.cookie_secret);
    Ok((csrf_set_cookie(&cookie, CSRF_COOKIE_TTL_SECS, !oidc.insecure), auth_url))
}

/// Why a callback failed: the page for the user and the reason for the log, which continues "failed".
struct CallbackError {
    status: u16,
    code: String,
    description: String,
    log: String,
}

/// Checks the callback and exchanges its code. Returns the ID token and the Unix time when it expires.
fn finish_flow(
    oidc: &SsoOidcConfig,
    metadata: &OidcProviderMetadata,
    r: &Request,
    csrf: &CsrfCookie,
) -> Result<(String, i64), CallbackError> {
    let fail = |status, code: &str, log: String| {
        Err(CallbackError { status, code: code.to_owned(), description: String::new(), log })
    };
    let query = r.query();
    // The state binds the callback to the specific authorization request (CSRF protection).
    if query.get("state") != csrf.state {
        return fail(400, "Invalid state parameter", ": state mismatch".to_owned());
    }
    // Handle Authentication Error Response per
    // https://openid.net/specs/openid-connect-core-1_0.html#AuthResponseValidation
    let error = query.get("error");
    if !error.is_empty() {
        let description = query.get("error_description").to_owned();
        let log = format!(": IdP returned error {} ({})", Quoted(error), Quoted(&description));
        return Err(CallbackError { status: 401, code: error.to_owned(), description, log });
    }
    let code = query.get("code");
    if code.is_empty() {
        return fail(400, "Missing code parameter", ": IdP returned no code".to_owned());
    }
    let exchange = CodeExchange {
        token_endpoint: &metadata.token_endpoint,
        client_id: &oidc.client_id,
        client_secret: &oidc.client_secret,
        code,
        redirect_url: &oidc.callback_url(&r.host),
    };
    let id_token = match exchange_code_for_id_token(&exchange, r.canceler()) {
        Ok(token) => token,
        Err(err) => {
            return fail(400, "Token exchange failed", format!(" to exchange code to id_token: {err:#}"));
        }
    };
    match validate_id_token(&id_token, metadata, &oidc.client_id, &hash_nonce(&csrf.nonce)) {
        Ok(expires_at) => Ok((id_token, expires_at)),
        Err(err) => fail(401, "Token verification failed", format!(" to validate id_token: {err:#}")),
    }
}
