//! OAuth2 tokens for Google Cloud from the application default credentials.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use esm_http::client::Request;
use esm_http::url::{Values, query_escape};
use esm_runtime::{clock, redact};
use parking_lot::Mutex;
use rustls::SignatureScheme;
use rustls::crypto::ring::sign::any_supported_type;
use rustls::sign::SigningKey;

use crate::net::HttpClient;

const SCOPES: &str =
    "https://www.googleapis.com/auth/devstorage.full_control https://www.googleapis.com/auth/cloud-platform";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_UNIVERSE: &str = "googleapis.com";
const TIMEOUT: Duration = Duration::from_secs(30);
/// The limit for finding out whether there is a metadata server.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Tokens are renewed this long before they expire.
const EXPIRY_WINDOW_SECS: i64 = 225;
const MAX_ATTEMPTS: u32 = 4;

/// The environment variable `name`, unless it is empty.
pub(super) type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

enum Grant {
    /// The URL of the token in the metadata server.
    Metadata(String),
    /// A JWT signed with the key of a service account.
    ServiceAccount { email: String, key_id: String, key: Arc<dyn SigningKey>, token_uri: String },
    /// The form with the refresh token of `gcloud auth application-default login`.
    User { form: String, token_uri: String },
}

pub(super) struct TokenSource {
    http: HttpClient,
    grant: Grant,
    /// The token and its expiration in Unix seconds.
    cached: Mutex<Option<(String, i64)>>,
}

impl TokenSource {
    /// Uses the credentials file at `path`, or searches for the default credentials if it is empty.
    pub fn new(http: HttpClient, path: &str, env: Env<'_>) -> Result<TokenSource> {
        let explicit =
            Some(path.to_owned()).filter(|p| !p.is_empty()).or_else(|| env("GOOGLE_APPLICATION_CREDENTIALS"));
        let config_dir = env("CLOUDSDK_CONFIG").unwrap_or_else(|| {
            let (base, dir) = if cfg!(windows) { ("APPDATA", "gcloud") } else { ("HOME", ".config/gcloud") };
            format!("{}/{dir}", env(base).unwrap_or_default())
        });
        let well_known = format!("{config_dir}/application_default_credentials.json");
        let file = explicit.or_else(|| Path::new(&well_known).is_file().then_some(well_known));
        let grant = match file {
            Some(path) => {
                let data = std::fs::read(&path).with_context(|| format!("open {path}"))?;
                parse_credentials_file(&data).with_context(|| format!("invalid credentials file {path:?}"))?
            }
            None => Grant::Metadata(find_metadata_server(&http, env)?),
        };
        Ok(TokenSource { http, grant, cached: Mutex::new(None) })
    }

    pub fn token(&self) -> Result<String> {
        let mut cached = self.cached.lock();
        let now = clock::now_secs() as i64;
        if let Some((token, expiration)) = cached.as_ref()
            && expiration - now > EXPIRY_WINDOW_SECS
        {
            return Ok(token.clone());
        }
        let mut attempt = 1;
        let (token, lifetime) = loop {
            match self.fetch() {
                Ok(token) => break token,
                Err((e, is_temporary)) if !is_temporary || attempt >= MAX_ATTEMPTS => {
                    return Err(e.context("cannot fetch token"));
                }
                Err(_) => self.http.ctx.sleep(Duration::from_millis(500 << attempt))?,
            }
            attempt += 1;
        };
        *cached = Some((token.clone(), now.saturating_add(lifetime)));
        Ok(token)
    }

    /// Returns a token with its lifetime in seconds, or an error and whether it is temporary.
    fn fetch(&self) -> Result<(String, i64), (anyhow::Error, bool)> {
        let request = self.request().map_err(|e| (e, false))?;
        let (response, body) = self.http.fetch(request, TIMEOUT).map_err(|e| (e, true))?;
        if response.status != 200 {
            let is_temporary = response.status >= 500 || matches!(response.status, 408 | 429);
            // The answer may reflect the credentials.
            let e = anyhow!("unexpected status code {}; response: {} bytes", response.status, body.len());
            return Err((e, is_temporary));
        }
        let parse = || {
            let json: serde_json::Value = serde_json::from_slice(&body).ok()?;
            let token = json["access_token"].as_str().filter(|t| !t.is_empty())?;
            Some((token.to_owned(), json["expires_in"].as_i64().unwrap_or(0)))
        };
        parse().ok_or_else(|| (anyhow!("cannot parse the token response of {} bytes", body.len()), false))
    }

    fn request(&self) -> Result<Request> {
        let form = |url: &str, body: String| -> Result<Request> {
            let mut request = Request::new("POST", url)
                .map_err(|_| anyhow!("cannot parse token_uri {:?}", redact::url(url)))?
                .with_body(body.into_bytes());
            request.headers.set("Content-Type", "application/x-www-form-urlencoded");
            Ok(request)
        };
        match &self.grant {
            Grant::Metadata(url) => {
                let mut request = Request::get(url)?;
                request.headers.set("Metadata-Flavor", "Google");
                Ok(request)
            }
            Grant::ServiceAccount { email, key_id, key, token_uri } => {
                let jwt = signed_jwt(email, key_id, key.as_ref(), token_uri, clock::now_secs())?;
                let mut q = Values::default();
                q.set("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer");
                q.set("assertion", &jwt);
                form(token_uri, q.encode())
            }
            Grant::User { form: body, token_uri } => form(token_uri, body.clone()),
        }
    }
}

/// Returns the URL of the token of the default service account.
fn find_metadata_server(http: &HttpClient, env: Env<'_>) -> Result<String> {
    let host = env("GCE_METADATA_HOST");
    let base = format!("http://{}", host.as_deref().unwrap_or("169.254.169.254"));
    if host.is_none() {
        let mut request = Request::get(&base)?;
        request.headers.set("Metadata-Flavor", "Google");
        let is_google = http
            .fetch(request, PROBE_TIMEOUT)
            .is_ok_and(|(response, _)| response.headers.value("Metadata-Flavor") == "Google");
        if !is_google {
            bail!(
                "credentials: could not find default credentials. See https://cloud.google.com/docs/authentication/external/set-up-adc for more information"
            );
        }
    }
    let scopes = query_escape(&SCOPES.replace(' ', ","));
    Ok(format!("{base}/computeMetadata/v1/instance/service-accounts/default/token?scopes={scopes}"))
}

/// The claims of a JWT for `email`, signed.
fn signed_jwt(email: &str, key_id: &str, key: &dyn SigningKey, aud: &str, now: u64) -> Result<String> {
    let encode = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let header = encode(serde_json::json!({"alg": "RS256", "typ": "JWT", "kid": key_id}));
    // The clock of the server may be behind.
    let iat = now.saturating_sub(10);
    let claims = encode(serde_json::json!({
        "iss": email, "scope": SCOPES, "aud": aud, "iat": iat, "exp": iat + 3600,
    }));
    let message = format!("{header}.{claims}");
    let signer = key.choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256]).context("the private key isn't an RSA key")?;
    let signature = signer.sign(message.as_bytes()).map_err(|_| anyhow!("cannot sign the JWT"))?;
    Ok(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

fn parse_credentials_file(data: &[u8]) -> Result<Grant> {
    // The errors of the parser may quote the keys.
    let json: serde_json::Value = serde_json::from_slice(data).map_err(|_| anyhow!("cannot parse it as JSON"))?;
    let get = |name: &str| json[name].as_str().unwrap_or("").to_owned();
    let universe = get("universe_domain");
    if !universe.is_empty() && universe != DEFAULT_UNIVERSE {
        bail!("unsupported universe_domain {universe:?}; only {DEFAULT_UNIVERSE:?} is supported");
    }
    let token_uri = match get("token_uri") {
        uri if uri.is_empty() => DEFAULT_TOKEN_URI.to_owned(),
        uri => uri,
    };
    match get("type").as_str() {
        "service_account" => {
            let key = rustls_pemfile::private_key(&mut get("private_key").as_bytes()).ok().flatten();
            let key = key.context("`private_key` isn't a PEM private key")?;
            let key = any_supported_type(&key).map_err(|_| anyhow!("unsupported `private_key`"))?;
            Ok(Grant::ServiceAccount { email: get("client_email"), key_id: get("private_key_id"), key, token_uri })
        }
        "authorized_user" => {
            let mut q = Values::default();
            q.set("grant_type", "refresh_token");
            for name in ["client_id", "client_secret", "refresh_token"] {
                q.set(name, &get(name));
            }
            Ok(Grant::User { form: q.encode(), token_uri })
        }
        "" => bail!("credentials: unsupported unidentified file type"),
        other => bail!("credentials: unsupported filetype {other:?}"),
    }
}

#[cfg(test)]
mod tests;
