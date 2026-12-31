//! The default credentials of Google, like `google.DefaultClient`: the file of
//! `GOOGLE_APPLICATION_CREDENTIALS`, the one of `gcloud`, else the metadata service.
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use esm_http::client::Request;
use esm_http::url::Values;
use esm_runtime::clock;
use parking_lot::Mutex;
use rustls::SignatureScheme;
use rustls::crypto::ring::sign::any_supported_type;
use serde::Deserialize;

use crate::discovery::common::from_json;
use crate::discovery::raw::RawClient;
use crate::redact::redact_url;

const SCOPE: &str = "https://www.googleapis.com/auth/compute.readonly";
const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// Where the APIs are; replaced by the tests.
pub(super) struct Endpoints {
    pub metadata: String,
    pub compute: String,
    pub credentials_file: Option<PathBuf>,
}

impl Default for Endpoints {
    fn default() -> Self {
        let env = |name: &str| std::env::var(name).unwrap_or_default();
        let host = env("GCE_METADATA_HOST");
        let metadata = if host.is_empty() { "metadata.google.internal".to_owned() } else { host };
        let explicit = env("GOOGLE_APPLICATION_CREDENTIALS");
        let credentials_file = if explicit.is_empty() {
            let (base, dir) = if cfg!(windows) { ("APPDATA", "gcloud") } else { ("HOME", ".config/gcloud") };
            let well_known = PathBuf::from(env(base)).join(dir).join("application_default_credentials.json");
            well_known.is_file().then_some(well_known)
        } else {
            Some(PathBuf::from(explicit))
        };
        Endpoints {
            metadata: format!("http://{metadata}"),
            compute: "https://compute.googleapis.com".to_owned(),
            credentials_file,
        }
    }
}

impl Endpoints {
    fn metadata_request(&self, path: &str) -> Result<Request> {
        let mut req = Request::get(&format!("{}/computeMetadata/v1/{path}", self.metadata))?;
        req.headers.set("Metadata-Flavor", "Google");
        Ok(req)
    }

    pub fn metadata_value(&self, client: &RawClient, path: &str) -> Result<String> {
        let resp = client.send(self.metadata_request(path)?)?;
        if resp.status != 200 {
            bail!("unexpected status code for {path:?}; got {}; want 200", resp.status);
        }
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    pub fn current_zone(&self, client: &RawClient) -> Result<String> {
        let data = self.metadata_value(client, "instance/zone")?;
        match data.split('/').collect::<Vec<_>>()[..] {
            [_, _, _, zone] => Ok(zone.to_owned()),
            _ => bail!(
                "unexpected data returned from GCE; it must contain something like `projects/projectnum/zones/zone`; data: {} bytes",
                data.len()
            ),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CredentialsFile {
    #[serde(rename = "type")]
    r#type: String,
    client_email: String,
    private_key: String,
    private_key_id: String,
    token_uri: String,
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

enum Grant {
    Metadata(String),
    /// A JWT signed with the key of a service account.
    ServiceAccount {
        email: String,
        key_id: String,
        key: Arc<dyn rustls::sign::SigningKey>,
        token_uri: String,
    },
    /// The refresh token of `gcloud auth application-default login`.
    User {
        form: String,
        token_uri: String,
    },
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Token {
    access_token: String,
    expires_in: i64,
}

pub(super) struct TokenSource {
    grant: Grant,
    /// The token and its expiration in monotonic nanoseconds.
    cached: Mutex<(String, i64)>,
}

/// The claims of a JWT for `email`, signed.
fn signed_jwt(email: &str, key_id: &str, key: &dyn rustls::sign::SigningKey, aud: &str, now: i64) -> Result<String> {
    let encode = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let header = encode(serde_json::json!({"alg": "RS256", "typ": "JWT", "kid": key_id}));
    let claims = encode(serde_json::json!({
        "iss": email, "scope": SCOPE, "aud": aud, "iat": now, "exp": now + 3600,
    }));
    let message = format!("{header}.{claims}");
    let signer = key.choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256]).context("the private key isn't an RSA key")?;
    let signature = signer.sign(message.as_bytes()).map_err(|_| anyhow!("cannot sign the JWT"))?;
    Ok(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

impl TokenSource {
    pub fn find_default(endpoints: &Endpoints) -> Result<TokenSource> {
        let grant = match &endpoints.credentials_file {
            Some(path) => {
                let data = std::fs::read(path).with_context(|| format!("cannot read credentials file {path:?}"))?;
                grant_of_file(&data).with_context(|| format!("invalid credentials file {path:?}"))?
            }
            None => Grant::Metadata(format!(
                "{}/computeMetadata/v1/instance/service-accounts/default/token?scopes={SCOPE}",
                endpoints.metadata
            )),
        };
        Ok(TokenSource { grant, cached: Mutex::new((String::new(), 0)) })
    }

    fn request(&self) -> Result<Request> {
        let form = |url: &str, body: String| -> Result<Request> {
            let mut req = Request::new("POST", url)
                .map_err(|_| anyhow!("cannot parse token_uri {:?}", redact_url(url)))?
                .with_body(body.into_bytes());
            req.headers.set("Content-Type", "application/x-www-form-urlencoded");
            Ok(req)
        };
        match &self.grant {
            Grant::Metadata(url) => {
                let mut req = Request::get(url).map_err(|_| anyhow!("cannot parse the metadata url"))?;
                req.headers.set("Metadata-Flavor", "Google");
                Ok(req)
            }
            Grant::ServiceAccount { email, key_id, key, token_uri } => {
                let now = clock::now_nanos() / 1_000_000_000;
                let jwt = signed_jwt(email, key_id, key.as_ref(), token_uri, now)?;
                let mut q = Values::default();
                q.set("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer");
                q.set("assertion", &jwt);
                form(token_uri, q.encode())
            }
            Grant::User { form: body, token_uri } => form(token_uri, body.clone()),
        }
    }

    pub fn token(&self, client: &RawClient) -> Result<String> {
        let mut cached = self.cached.lock();
        let now = clock::monotonic_nanos();
        if cached.1 - now > 10_000_000_000 {
            return Ok(cached.0.clone());
        }
        let resp = client.send(self.request()?).map_err(|e| anyhow!("cannot obtain an oauth2 token: {e:#}"))?;
        if resp.status != 200 {
            bail!("cannot obtain an oauth2 token: unexpected status code {}", resp.status);
        }
        let token: Token = from_json(&resp.body)
            .map_err(|_| anyhow!("cannot parse the oauth2 token response of {} bytes", resp.body.len()))?;
        let lifetime = token.expires_in.clamp(0, 24 * 3600) * 1_000_000_000;
        *cached = (token.access_token, now.saturating_add(lifetime));
        Ok(cached.0.clone())
    }
}

fn grant_of_file(data: &[u8]) -> Result<Grant> {
    // The errors of the parser may quote the keys.
    let file: CredentialsFile = from_json(data).map_err(|_| anyhow!("cannot parse it as JSON"))?;
    let token_uri = if file.token_uri.is_empty() { TOKEN_URI.to_owned() } else { file.token_uri };
    match file.r#type.as_str() {
        "service_account" => {
            let key = rustls_pemfile::private_key(&mut file.private_key.as_bytes())
                .ok()
                .flatten()
                .context("`private_key` isn't a PEM private key")?;
            let key = any_supported_type(&key).map_err(|_| anyhow!("unsupported `private_key`"))?;
            Ok(Grant::ServiceAccount { email: file.client_email, key_id: file.private_key_id, key, token_uri })
        }
        "authorized_user" => {
            let mut q = Values::default();
            q.set("grant_type", "refresh_token");
            q.set("client_id", &file.client_id);
            q.set("client_secret", &file.client_secret);
            q.set("refresh_token", &file.refresh_token);
            Ok(Grant::User { form: q.encode(), token_uri })
        }
        other => bail!("unsupported credentials type {other:?}"),
    }
}
