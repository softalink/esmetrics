//! Users which authorize with JWT: `jwt.go`.
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_auth_lib::jwt::{self, Claim, Token, VerifierPool, VmAccessClaim};
use esm_http::url::{Url, Values};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{clock, infof, redact};
use yaml_rust2::Yaml;

use super::config::{AuthConfig, Header, HeadersConf, User, UserInfo, vm_access_claim_from_yaml};
use super::oidc::{OidcDiscovererPool, Slot};
use super::url_prefix::{BackendUrl, UrlPrefix};
use super::yaml;

const PLACEHOLDER_PREFIX: &str = "{{";

const METRICS_TENANT: &str = "{{.MetricsTenant}}";
const METRICS_ACCOUNT_ID: &str = "{{.MetricsAccountID}}";
const METRICS_PROJECT_ID: &str = "{{.MetricsProjectID}}";
const METRICS_EXTRA_LABELS: &str = "{{.MetricsExtraLabels}}";
const METRICS_EXTRA_FILTERS: &str = "{{.MetricsExtraFilters}}";
const LOGS_ACCOUNT_ID: &str = "{{.LogsAccountID}}";
const LOGS_PROJECT_ID: &str = "{{.LogsProjectID}}";
const LOGS_EXTRA_FILTERS: &str = "{{.LogsExtraFilters}}";
const LOGS_EXTRA_STREAM_FILTERS: &str = "{{.LogsExtraStreamFilters}}";

const ALL_PLACEHOLDERS: [&str; 9] = [
    METRICS_TENANT,
    METRICS_ACCOUNT_ID,
    METRICS_PROJECT_ID,
    METRICS_EXTRA_LABELS,
    METRICS_EXTRA_FILTERS,
    LOGS_ACCOUNT_ID,
    LOGS_PROJECT_ID,
    LOGS_EXTRA_FILTERS,
    LOGS_EXTRA_STREAM_FILTERS,
];

const URL_PATH_PLACEHOLDERS: [&str; 5] =
    [METRICS_TENANT, METRICS_ACCOUNT_ID, METRICS_PROJECT_ID, LOGS_ACCOUNT_ID, LOGS_PROJECT_ID];

/// The `jwt` section of a user.
#[derive(Default)]
pub(super) struct JwtConfig {
    pub public_keys: Vec<String>,
    pub public_key_files: Vec<String>,
    pub skip_verify: bool,
    /// The issuer in the `oidc` section.
    pub oidc_issuer: Option<String>,
    pub match_claims: BTreeMap<String, String>,
    pub parsed_match_claims: Vec<Claim>,
    pub default_vm_access_claim: Option<VmAccessClaim>,
    /// The request header which gets the token of the SSO cookie as `Bearer <token>`.
    pub proxy_cookie_authorization_token: String,
    /// Verifies the tokens. The one for public keys never changes, while OIDC discovery updates it.
    pub verifier_pool: Slot<VerifierPool>,
}

impl PartialEq for JwtConfig {
    fn eq(&self, other: &Self) -> bool {
        self.public_keys == other.public_keys
            && self.public_key_files == other.public_key_files
            && self.skip_verify == other.skip_verify
            && self.oidc_issuer == other.oidc_issuer
            && self.match_claims == other.match_claims
            && self.default_vm_access_claim == other.default_vm_access_claim
            && self.proxy_cookie_authorization_token == other.proxy_cookie_authorization_token
    }
}

impl JwtConfig {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut out = Self::default();
        yaml::fill(v, "main.JWTConfig", |key, v| {
            match key {
                "public_keys" => out.public_keys = yaml::string_list(v)?,
                "public_key_files" => out.public_key_files = yaml::string_list(v)?,
                "skip_verify" => out.skip_verify = yaml::boolean(v)?,
                "oidc" => {
                    out.oidc_issuer = yaml::optional(v, |v| {
                        let mut issuer = String::new();
                        yaml::fill(v, "main.oidcConfig", |key, v| {
                            if key == "issuer" {
                                issuer = yaml::string(v)?;
                            }
                            Ok(key == "issuer")
                        })?;
                        Ok(issuer)
                    })?;
                }
                "match_claims" => out.match_claims = yaml::string_map(v)?,
                "default_vm_access_claim" => {
                    out.default_vm_access_claim = yaml::optional(v, vm_access_claim_from_yaml)?;
                }
                "proxy_cookie_authorization_token" => {
                    out.proxy_cookie_authorization_token = yaml::string(v)?;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(out)
    }

    /// Parses the claims, and returns them in the form which identifies the user.
    fn init_claims(&mut self) -> Result<String> {
        self.parsed_match_claims = self
            .match_claims
            .iter()
            .map(|(k, v)| {
                Claim::new(k, v)
                    .with_context(|| format!("incorrect match claim, key={}, value regex={}", Quoted(k), Quoted(v)))
            })
            .collect::<Result<_>>()?;
        let mut claims: Vec<_> = self.match_claims.iter().map(|(k, v)| format!("{k}={v}")).collect();
        claims.sort();
        Ok(claims.join(","))
    }

    /// Creates the verifiers of the public keys, or subscribes to those of the OIDC issuer.
    fn init_verifier(&self, oidc: &mut OidcDiscovererPool) -> Result<()> {
        if !self.public_keys.is_empty() || !self.public_key_files.is_empty() {
            let mut keys = Vec::with_capacity(self.public_keys.len() + self.public_key_files.len());
            for key in &self.public_keys {
                keys.push(jwt::parse_key(key.as_bytes())?);
            }
            for path in &self.public_key_files {
                let data = std::fs::read(path).map_err(|e| {
                    // The text of Go.
                    let reason = match e.kind() {
                        std::io::ErrorKind::NotFound => "no such file or directory".to_owned(),
                        std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
                        _ => e.to_string(),
                    };
                    anyhow::anyhow!("cannot read public key from file {}: open {path}: {reason}", Quoted(path))
                })?;
                let key = jwt::parse_key(&data)
                    .with_context(|| format!("cannot parse public key from file {}", Quoted(path)))?;
                keys.push(key);
            }
            *self.verifier_pool.write() = Some(Arc::new(VerifierPool::new(&keys)?));
        }
        let Some(issuer) = &self.oidc_issuer else { return Ok(()) };
        if !self.public_keys.is_empty() || !self.public_key_files.is_empty() || self.skip_verify {
            bail!("jwt with oidc cannot contain public keys or have skip_verify=true");
        }
        if issuer.is_empty() {
            bail!("oidc issuer cannot be empty");
        }
        let shown = redact::url(issuer);
        let Ok(url) = Url::parse(issuer) else { bail!("oidc issuer {} must be a valid URL", Quoted(&shown)) };
        if url.scheme != "https" && url.scheme != "http" {
            bail!("oidc issuer {} must have http or https scheme", Quoted(&shown));
        }
        oidc.subscribe_to_verifier(issuer, &self.verifier_pool);
        Ok(())
    }
}

/// Initializes the users with JWT. The ones with more claims to match come first.
pub(super) fn parse_jwt_users(ac: &mut AuthConfig, oidc: &mut OidcDiscovererPool) -> Result<Vec<Arc<User>>> {
    let mut users = Vec::new();
    // The names of the users by their claims.
    let mut unique_claims: HashMap<String, String> = HashMap::new();
    for (idx, slot) in ac.users.iter_mut().enumerate() {
        if slot.as_ref().is_none_or(|ui| ui.jwt.is_none()) {
            continue;
        }
        let Some(mut ui) = slot.take() else { continue };
        let Some(config) = &mut ui.jwt else { continue };
        if [&ui.auth_token, &ui.bearer_token, &ui.username, &ui.password].iter().any(|s| !s.is_empty()) {
            bail!("auth_token, bearer_token, username and password cannot be specified if jwt is set");
        }
        if config.public_keys.is_empty()
            && config.public_key_files.is_empty()
            && !config.skip_verify
            && config.oidc_issuer.is_none()
        {
            bail!("jwt must contain at least a single public key, public_key_files, oidc or have skip_verify=true");
        }
        let claims = config.init_claims()?;
        if let Some(old_name) = unique_claims.get(&claims) {
            bail!(
                "duplicate match claims={} found for name={} at idx={idx}; the previous one is set for name={}",
                Quoted(&claims),
                Quoted(&ui.name),
                Quoted(old_name)
            );
        }
        unique_claims.insert(claims, ui.name.clone());
        config.init_verifier(oidc)?;
        users.push(Arc::new(User::new(ui, true, &ac.ms)?));
    }
    // More specific claims win in case of a clash.
    users.sort_by_key(|u| std::cmp::Reverse(u.info.jwt.as_ref().map_or(0, |c| c.match_claims.len())));
    Ok(users)
}

/// Finds the user for the tokens of a request and for the token of its SSO cookie, which may be empty.
pub(super) fn find_jwt_user(
    users: &[Arc<User>],
    tokens: &[String],
    sso_token: &str,
    log_invalid: bool,
) -> Option<(Arc<User>, Token)> {
    if users.is_empty() {
        return None;
    }
    let log = |message: &str| {
        if log_invalid {
            infof!("{}", message);
        }
    };
    let now = i64::try_from(clock::now_secs()).unwrap_or(i64::MAX);
    let find = |token: &str, enforce_auth_prefix: bool, expired: &str| {
        let token = Token::parse(token, enforce_auth_prefix)
            .map_err(|err| log(&format!("cannot parse jwt token: {err:#}")))
            .ok()?;
        if token.is_expired(now) {
            log(expired);
            return None;
        }
        let user = find_user_by_token(&token, users).map_err(|reason| log(&reason)).ok()?;
        Some((Arc::clone(user), token))
    };
    let jwt_tokens = tokens.iter().filter(|t| t.matches('.').count() == 2);
    jwt_tokens
        .map(|t| t.strip_prefix("http_auth:").unwrap_or(t))
        .find_map(|t| find(t, true, "jwt token is expired"))
        .or_else(|| if sso_token.is_empty() { None } else { find(sso_token, false, "cookie token is expired") })
}

/// Returns the first user whose claims match, if it accepts the signature. Otherwise returns the reason.
fn find_user_by_token<'a>(token: &Token, users: &'a [Arc<User>]) -> Result<&'a Arc<User>, String> {
    let matching = users.iter().find_map(|user| {
        let config = user.info.jwt.as_ref()?;
        token.match_claims(&config.parsed_match_claims).then_some((user, config))
    });
    let Some((user, config)) = matching else { return Err("no user match jwt token".to_owned()) };
    if config.skip_verify {
        return Ok(user);
    }
    if let Some(issuer) = &config.oidc_issuer {
        // OIDC requires iss claim.
        // It must match the discovery issuer URL set in OIDC config.
        // https://openid.net/specs/openid-connect-discovery-1_0.html#ProviderMetadata
        if token.issuer().is_empty() {
            return Err("jwt token must have issuer filed".to_owned());
        }
        if token.issuer() != issuer {
            return Err(format!(
                "jwt token issuer: {} does not match oidc issuer: {}",
                Quoted(token.issuer()),
                Quoted(&redact::url(issuer))
            ));
        }
    }
    let Some(pool) = config.verifier_pool.read().clone() else { return Err("jwt verifier not initialed".to_owned()) };
    pool.verify(token).map_err(|err| format!("cannot verify jwt token: {err}"))?;
    Ok(user)
}

/// The values which replace `placeholder`; `None` if it isn't one.
fn placeholder_values<'a>(claim: &'a VmAccessClaim, placeholder: &str) -> Option<Cow<'a, [String]>> {
    let number = |n: u32| Some(Cow::Owned(vec![n.to_string()]));
    match placeholder {
        METRICS_TENANT => Some(Cow::Owned(vec![format!("{}:{}", claim.metrics_account_id, claim.metrics_project_id)])),
        METRICS_ACCOUNT_ID => number(claim.metrics_account_id),
        METRICS_PROJECT_ID => number(claim.metrics_project_id),
        METRICS_EXTRA_LABELS => Some(Cow::Borrowed(&claim.metrics_extra_labels)),
        METRICS_EXTRA_FILTERS => Some(Cow::Borrowed(&claim.metrics_extra_filters)),
        LOGS_ACCOUNT_ID => number(claim.logs_account_id),
        LOGS_PROJECT_ID => number(claim.logs_project_id),
        LOGS_EXTRA_FILTERS => Some(Cow::Borrowed(&claim.logs_extra_filters)),
        LOGS_EXTRA_STREAM_FILTERS => Some(Cow::Borrowed(&claim.logs_extra_stream_filters)),
        _ => None,
    }
}

/// Replaces the placeholders in the URL of a backend and in its request headers.
pub(super) fn replace_jwt_placeholders<'a>(
    bu: &'a BackendUrl,
    hc: &'a HeadersConf,
    claim: &VmAccessClaim,
) -> (Cow<'a, Url>, Cow<'a, HeadersConf>) {
    let url = if bu.has_placeholders { Cow::Owned(replace_in_url(&bu.url, claim)) } else { Cow::Borrowed(&bu.url) };
    if !hc.has_any_placeholders {
        return (url, Cow::Borrowed(hc));
    }
    let replace = |h: &Header| match placeholder_values(claim, &h.value) {
        Some(values) => Header::new(&h.name, &values.join(",")),
        None => h.clone(),
    };
    let mut replaced = hc.clone();
    replaced.request_headers = hc.request_headers.iter().map(replace).collect();
    (url, Cow::Owned(replaced))
}

fn replace_in_url(url: &Url, claim: &VmAccessClaim) -> Url {
    let mut out = url.clone();
    for placeholder in URL_PATH_PLACEHOLDERS {
        if let Some([value]) = placeholder_values(claim, placeholder).as_deref() {
            out.path = out.path.replace(placeholder, value);
        }
    }
    let query = out.query();
    if !query.iter().any(|(_, v)| ALL_PLACEHOLDERS.contains(&v)) {
        return out;
    }
    // The replaced values follow the static ones.
    let mut replaced = Values::default();
    let mut templated = Values::default();
    for ((name, value), (_, text)) in query.iter_bytes().zip(query.iter()) {
        match placeholder_values(claim, text) {
            Some(values) => values.iter().for_each(|v| templated.add_bytes(name.to_vec(), v.clone().into_bytes())),
            None => replaced.add_bytes(name.to_vec(), value.to_vec()),
        }
    }
    templated.iter_bytes().for_each(|(k, v)| replaced.add_bytes(k.to_vec(), v.to_vec()));
    out.raw_query = replaced.encode();
    out
}

/// Checks the placeholders of a user. Only users with JWT may have them.
pub(super) fn check_placeholders(ui: &mut UserInfo, is_allowed: bool) -> Result<()> {
    if let Some(up) = &ui.url_prefix {
        check_url_placeholders(up, is_allowed)?;
    }
    check_header_placeholders(&mut ui.headers_conf, is_allowed)?;
    if let Some(up) = &ui.default_url {
        check_url_placeholders(up, is_allowed).context("invalid `default_url` placeholders")?;
    }
    for m in &mut ui.url_maps {
        if let Some(up) = &m.url_prefix {
            check_url_placeholders(up, is_allowed).context("invalid `url_map` `url_prefix` placeholders")?;
        }
        check_header_placeholders(&mut m.headers_conf, is_allowed).context("invalid `url_map` headers placeholders")?;
    }
    Ok(())
}

fn check_url_placeholders(up: &UrlPrefix, is_allowed: bool) -> Result<()> {
    let supported = || ALL_PLACEHOLDERS.join(", ");
    for url in &up.bus_original {
        if url.path.contains(PLACEHOLDER_PREFIX) {
            let path = Quoted(&url.path);
            if !is_allowed {
                bail!("placeholder: {path} is only allowed at JWT token context");
            }
            let rest = ALL_PLACEHOLDERS.iter().fold(url.path.clone(), |rest, p| rest.replace(p, ""));
            if rest.contains(PLACEHOLDER_PREFIX) {
                bail!("invalid placeholder found in URL request path: {path}, supported values are: {}", supported());
            }
        }
        for (name, value) in url.query().iter().filter(|(_, v)| v.contains(PLACEHOLDER_PREFIX)) {
            let (name, shown) = (Quoted(name), Quoted(value));
            if !is_allowed {
                bail!("query param: {name} with placeholder: {shown} is only allowed at JWT token context");
            }
            if !ALL_PLACEHOLDERS.contains(&value) {
                bail!(
                    "query param: {name} has unsupported placeholder string: {shown}, supported values are: {}",
                    supported()
                );
            }
        }
    }
    Ok(())
}

fn check_header_placeholders(hc: &mut HeadersConf, is_allowed: bool) -> Result<()> {
    // A value with a misspelled placeholder may hold a secret next to it.
    let shown = |h: &Header| {
        let value = if redact::is_secret_header(&h.name) { "xxxxx" } else { &h.value };
        (Quoted(&h.name).to_string(), Quoted(value).to_string())
    };
    for h in hc.request_headers.iter().filter(|h| h.value.contains(PLACEHOLDER_PREFIX)) {
        let (name, value) = shown(h);
        if !is_allowed {
            bail!("request header: {name} placeholder: {value} is only supported at JWT context");
        }
        if !ALL_PLACEHOLDERS.contains(&h.value.as_str()) {
            bail!(
                "request header: {name} has unsupported placeholder: {value}, supported values are: {}",
                ALL_PLACEHOLDERS.join(", ")
            );
        }
        hc.has_any_placeholders = true;
    }
    if let Some(h) = hc.response_headers.iter().find(|h| h.value.contains(PLACEHOLDER_PREFIX)) {
        let (name, value) = shown(h);
        bail!(
            "response header placeholders are not supported; found placeholder prefix at header: {name} with value: {value}"
        );
    }
    Ok(())
}

pub(super) fn has_any_placeholders(url: &Url) -> bool {
    url.path.contains(PLACEHOLDER_PREFIX) || url.query().iter().any(|(_, v)| v.starts_with(PLACEHOLDER_PREFIX))
}
