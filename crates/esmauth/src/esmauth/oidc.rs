//! OpenID Connect: discovery of the keys of identity providers, and the token exchange. Ports `oidc.go`.
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender};
use esm_auth_lib::jwt::{Claim, Token, VerifierPool, parse_jwks};
use esm_http::Canceler;
use esm_http::client::{Client, Request, Response};
use esm_http::url::{Url, Values};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{clock, errorf, redact};
use esm_util::timeutil::{add_jitter_to_duration, wait_or_stop};
use parking_lot::RwLock;
use serde_json::Value;

use super::config::quote_meta;

/// A value which discovery fills in and updates; `None` before the first success.
pub(super) type Slot<T> = Arc<RwLock<Option<Arc<T>>>>;

/// Identity providers are asked again after a failure.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// OIDC may return Cache-Control header with max-age directive. It could be used instead.
/// <https://openid.net/specs/openid-connect-core-1_0.html#RotateEncKeys>
const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// The limit on responses of an identity provider. As per
/// <https://openid.net/specs/openid-connect-discovery-1_0.html#ProviderConfigurationResponse>
/// a valid response is a moderate-size JSON object.
const MAX_RESPONSE_SIZE: u64 = 1 << 20;

/// See <https://openid.net/specs/openid-connect-discovery-1_0.html#ProviderMetadata>.
#[derive(Debug)]
pub(super) struct OidcProviderMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub verifier_pool: Arc<VerifierPool>,
}

/// Follows redirects only within the first host.
pub(super) static OIDC_HTTP_CLIENT: LazyLock<Client> = LazyLock::new(|| Client {
    timeout: Some(Duration::from_secs(5)),
    check_redirect: Some(|next: &Url, first: &Url| {
        if !next.host.eq_ignore_ascii_case(&first.host) {
            bail!("redirect to {} is not allowed; it must stay within {}", Quoted(&next.host), Quoted(&first.host));
        }
        Ok(())
    }),
    ..Client::default()
});

/// The discoverers of all the issuers in a config.
#[derive(Default)]
pub(super) struct OidcDiscovererPool {
    discoverers: HashMap<String, OidcDiscoverer>,
    running: Option<(Sender<()>, Vec<JoinHandle<()>>)>,
}

#[derive(Default)]
struct OidcDiscoverer {
    issuer: String,
    metadata: Vec<Slot<OidcProviderMetadata>>,
    verifiers: Vec<Slot<VerifierPool>>,
}

impl OidcDiscovererPool {
    /// Makes discovery put the metadata of `issuer` into `slot`.
    pub fn subscribe_to_metadata(&mut self, issuer: &str, slot: &Slot<OidcProviderMetadata>) {
        self.discoverer(issuer).metadata.push(Arc::clone(slot));
    }

    /// Makes discovery put the keys of `issuer` into `slot`.
    pub fn subscribe_to_verifier(&mut self, issuer: &str, slot: &Slot<VerifierPool>) {
        self.discoverer(issuer).verifiers.push(Arc::clone(slot));
    }

    fn discoverer(&mut self, issuer: &str) -> &mut OidcDiscoverer {
        self.discoverers
            .entry(issuer.to_owned())
            .or_insert_with(|| OidcDiscoverer { issuer: issuer.to_owned(), ..OidcDiscoverer::default() })
    }

    /// Runs the first discovery, and then starts the threads repeating it. If the first one fails, the
    /// slots stay empty until the next one.
    pub fn start_discovery(&mut self) {
        let (stop, stopped) = crossbeam_channel::bounded(0);
        let discoverers: Vec<_> = self.discoverers.drain().map(|(_, d)| d).collect();
        std::thread::scope(|s| {
            for d in &discoverers {
                let stopped = &stopped;
                s.spawn(move || {
                    if let Err(err) = d.refresh_metadata(stopped) {
                        errorf!(
                            "failed to refresh OIDC provider metadata at start for issuer {}: {:#}",
                            Quoted(&redact::url(&d.issuer)),
                            err
                        );
                    }
                });
            }
        });
        let threads = discoverers
            .into_iter()
            .map(|d| {
                let stopped = stopped.clone();
                std::thread::spawn(move || d.run(&stopped))
            })
            .collect();
        self.running = Some((stop, threads));
    }

    pub fn stop_discovery(&mut self) {
        let Some((stop, threads)) = self.running.take() else { return };
        drop(stop);
        for thread in threads {
            let _ = thread.join();
        }
    }
}

impl Drop for OidcDiscovererPool {
    fn drop(&mut self) {
        self.stop_discovery();
    }
}

impl OidcDiscoverer {
    fn run(&self, stopped: &Receiver<()>) {
        let mut interval = RETRY_INTERVAL;
        while wait_or_stop(add_jitter_to_duration(interval), stopped) {
            interval = match self.refresh_metadata(stopped) {
                Ok(()) => REFRESH_INTERVAL,
                Err(_) if Canceler::from_channel(stopped.clone()).is_canceled() => return,
                Err(err) => {
                    errorf!(
                        "failed to refresh OIDC verifier pool for issuer {}: {:#}",
                        Quoted(&redact::url(&self.issuer)),
                        err
                    );
                    RETRY_INTERVAL
                }
            };
        }
    }

    fn refresh_metadata(&self, stopped: &Receiver<()>) -> Result<()> {
        let metadata = fetch_provider_metadata(&self.issuer, stopped)?;
        // authorization_endpoint and token_endpoint are only required by SSO subscribers.
        if !self.metadata.is_empty() {
            if metadata.authorization_endpoint.is_empty() {
                bail!("fetched metadata invalid; authorization_endpoint empty (required for SSO)");
            }
            if metadata.token_endpoint.is_empty() {
                bail!("fetched metadata invalid; token_endpoint empty (required for SSO)");
            }
        }
        let metadata = Arc::new(metadata);
        for slot in &self.metadata {
            *slot.write() = Some(Arc::clone(&metadata));
        }
        for slot in &self.verifiers {
            *slot.write() = Some(Arc::clone(&metadata.verifier_pool));
        }
        Ok(())
    }
}

fn read_body(response: Response) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    response.body.take(MAX_RESPONSE_SIZE).read_to_end(&mut body)?;
    Ok(body)
}

/// Fetches `url`, which `what` describes in errors.
fn fetch(url: &str, what: &str, stopped: &Receiver<()>) -> Result<Vec<u8>> {
    let redacted = redact::url(url);
    let shown = Quoted(&redacted);
    let mut request =
        Request::get(url).with_context(|| format!("failed to create request for fetching {what} from {shown}"))?;
    request.cancel = Some(Canceler::from_channel(stopped.clone()));
    let response = OIDC_HTTP_CLIENT.send(request).with_context(|| format!("failed to fetch {what} from {shown}"))?;
    if response.status != 200 {
        bail!("unexpected status code {} when fetching {what} from {shown}", response.status);
    }
    read_body(response).with_context(|| format!("failed to read response body from {shown}"))
}

fn fetch_provider_metadata(issuer: &str, stopped: &Receiver<()>) -> Result<OidcProviderMetadata> {
    let config_url = format!("{}/.well-known/openid-configuration", issuer.strip_suffix('/').unwrap_or(issuer));
    let body = fetch(&config_url, "openid config", stopped)?;
    let config: Value = serde_json::from_slice(&body)
        .with_context(|| format!("failed to decode openid config from {}", Quoted(&redact::url(&config_url))))?;
    let field = |name: &str| config.get(name).and_then(Value::as_str).unwrap_or("").to_owned();

    // The fields below are all required as per
    // https://openid.net/specs/openid-connect-discovery-1_0.html#ProviderMetadata
    let (got_issuer, jwks_uri) = (field("issuer"), field("jwks_uri"));
    if got_issuer.is_empty() {
        bail!("fetched metadata invalid; issuer empty");
    }
    if jwks_uri.is_empty() {
        bail!("fetched metadata invalid; jwks_uri empty");
    }
    // The issuer in the OIDC configuration must match the expected issuer.
    // https://openid.net/specs/openid-connect-core-1_0.html#RotateEncKeys
    if got_issuer != issuer {
        bail!(
            "openid configuration issuer {} does not match expected issuer {}",
            Quoted(&redact::url(&got_issuer)),
            Quoted(&redact::url(issuer))
        );
    }
    let keys = fetch(&jwks_uri, "jwks keys", stopped)?;
    let verifier_pool = parse_jwks(&keys)
        .with_context(|| format!("failed to parse jwks keys from {}", Quoted(&redact::url(&jwks_uri))))?;
    Ok(OidcProviderMetadata {
        issuer: got_issuer,
        authorization_endpoint: field("authorization_endpoint"),
        token_endpoint: field("token_endpoint"),
        verifier_pool: Arc::new(verifier_pool),
    })
}

/// What a client needs to exchange an authorization code.
pub(super) struct CodeExchange<'a> {
    pub token_endpoint: &'a str,
    pub client_id: &'a str,
    pub client_secret: &'a str,
    pub code: &'a str,
    pub redirect_url: &'a str,
}

/// Exchanges the authorization code for an ID token.
pub(super) fn exchange_code_for_id_token(e: &CodeExchange, cancel: Canceler) -> Result<String> {
    let mut params = Values::default();
    params.set("grant_type", "authorization_code");
    params.set("code", e.code);
    params.set("redirect_uri", e.redirect_url);
    params.set("client_id", e.client_id);
    params.set("client_secret", e.client_secret);

    let mut request = Request::new("POST", e.token_endpoint)
        .context("cannot create token request")?
        .with_body(params.encode().into_bytes());
    request.headers.set("Content-Type", "application/x-www-form-urlencoded");
    request.cancel = Some(cancel);
    let response = OIDC_HTTP_CLIENT.send(request).context("token request failed")?;
    let status = response.status;
    let body = read_body(response).context("cannot read token response")?;
    if status != 200 {
        // Go shows the body, which may repeat the secret of the client.
        bail!("token endpoint returned status {status}: {} bytes", body.len());
    }
    let response: Value =
        serde_json::from_slice(&body).map_err(|_| anyhow!("cannot unmarshal token response: invalid JSON"))?;
    match response.get("id_token").and_then(Value::as_str) {
        None | Some("") => bail!("token response missing id_token"),
        Some(token) => Ok(token.to_owned()),
    }
}

/// Validates an ID token: its signature, expiration, issuer, audience and the nonce, which prevents replay attacks.
/// Returns the Unix time when it expires.
/// See <https://openid.net/specs/openid-connect-core-1_0.html#IDTokenValidation>.
pub(super) fn validate_id_token(
    id_token: &str,
    metadata: &OidcProviderMetadata,
    client_id: &str,
    expected_nonce: &str,
) -> Result<i64> {
    let token = Token::parse(id_token, false).context("cannot parse id_token")?;
    metadata.verifier_pool.verify(&token).context("signature verification failed")?;
    if token.is_expired(i64::try_from(clock::now_secs()).unwrap_or(i64::MAX)) {
        bail!("id_token is expired");
    }
    if token.issuer() != metadata.issuer {
        bail!("issuer mismatch: got {}, want {}", Quoted(token.issuer()), Quoted(&metadata.issuer));
    }
    // The aud claim MUST contain the client_id per OIDC Core.
    // Verifying it prevents accepting tokens issued for a different client of the same IdP.
    // See step 3 in
    // https://openid.net/specs/openid-connect-core-1_0.html#IDTokenValidation
    let audience = Claim::new("aud", &quote_meta(client_id)).context("cannot build aud claim")?;
    if !token.match_claims(&[audience]) {
        bail!("audience mismatch: token not issued for client_id {}", Quoted(client_id));
    }
    let nonce = Claim::new("nonce", &quote_meta(expected_nonce)).context("cannot build nonce claim")?;
    if !token.match_claims(&[nonce]) {
        bail!("nonce mismatch");
    }
    Ok(token.expires_at())
}
