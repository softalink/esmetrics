//! The OAuth2 client credentials grant, with the behaviour of `golang.org/x/oauth2`.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use esm_runtime::fscore::get_filepath;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{clock, redact};
use parking_lot::Mutex;

use super::config::OAuth2Config;
use super::options::{Config, Options, parse_headers, secret_digest, secret_path};
use crate::client::{Client, Proxy, Request, RoundTripper, read_password_from_file_or_http};
use crate::httputil::new_transport;
use crate::url::{Url, Values, query_escape};

/// Tokens are renewed this long before they expire.
const EXPIRY_DELTA_SECS: u64 = 10;

#[derive(Clone)]
struct Token {
    access_token: String,
    token_type: String,
    /// Unix seconds; `None` if the token doesn't expire.
    expiry: Option<u64>,
}

struct State {
    client_secret: String,
    client: Option<Client>,
    token: Option<Token>,
    /// Whether the client id and secret go into the body instead of the header, once known.
    in_params: Option<bool>,
}

pub(super) struct OAuth2TokenSource {
    config: OAuth2Config,
    client_secret_file: String,
    /// The TLS settings of the token endpoint.
    auth_config: Arc<Config>,
    proxy_url: Option<Url>,
    token_url_headers: Vec<(String, String)>,
    state: Mutex<State>,
}

/// Unlike Go, the secrets appear as digests only.
impl std::fmt::Display for OAuth2TokenSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = &self.config;
        let params: BTreeMap<&str, String> =
            c.endpoint_params.iter().map(|(k, v)| (k.as_str(), secret_digest(v))).collect();
        let headers: Vec<String> =
            self.token_url_headers.iter().map(|(k, v)| format!("{k}: {}", secret_digest(v))).collect();
        write!(
            f,
            "clientID={}, clientSecret={}, clientSecretFile={}, scopes={:?}, endpointParams={params:?}, tokenURL={}, proxyURL={}, tokenURLHeaders={headers:?}, tlsConfig={{{}}}",
            Quoted(&c.client_id),
            secret_digest(c.client_secret.as_ref().map_or("", |s| &s.0)),
            secret_path(&self.client_secret_file),
            c.scopes,
            secret_path(&c.token_url),
            secret_path(&c.proxy_url),
            self.auth_config
        )
    }
}

impl OAuth2Config {
    pub(super) fn validate(&self) -> Result<()> {
        if self.client_id.is_empty() {
            bail!("client_id cannot be empty");
        }
        if self.client_secret.is_none() && self.client_secret_file.is_empty() {
            bail!("ClientSecret or ClientSecretFile must be set");
        }
        if self.client_secret.is_some() && !self.client_secret_file.is_empty() {
            bail!("ClientSecret and ClientSecretFile cannot be set simultaneously");
        }
        if self.token_url.is_empty() {
            bail!("token_url cannot be empty");
        }
        Ok(())
    }
}

impl OAuth2TokenSource {
    pub(super) fn new(base_dir: &str, o: &OAuth2Config) -> Result<Self> {
        o.validate()?;
        // The secret file may not exist yet, so it is read before each token request.
        let client_secret_file =
            if o.client_secret_file.is_empty() { String::new() } else { get_filepath(base_dir, &o.client_secret_file) };
        let options = Options { base_dir: base_dir.to_owned(), tls_config: o.tls_config.clone(), ..Options::default() };
        let auth_config = options.new_config().context("cannot parse TLS config for OAuth2")?;
        let proxy_url = if o.proxy_url.is_empty() {
            None
        } else {
            let url = Url::parse(&o.proxy_url)
                .map_err(|e| anyhow!("cannot parse proxy_url={}: {e}", Quoted(&redact::url(&o.proxy_url))))?;
            Some(url)
        };
        let token_url_headers = parse_headers(&o.headers).context("cannot parse headers for token_url")?;
        let client_secret = o.client_secret.as_ref().map_or_else(String::new, |s| s.0.clone());
        Ok(Self {
            config: o.clone(),
            client_secret_file,
            auth_config: Arc::new(auth_config),
            proxy_url,
            token_url_headers,
            state: Mutex::new(State { client_secret, client: None, token: None, in_params: None }),
        })
    }

    /// The `Authorization` header with a valid token.
    pub(super) fn auth_header(&self) -> Result<String> {
        self.token().context("cannot get OAuth2 token").map(|t| {
            let token_type = match t.token_type.to_ascii_lowercase().as_str() {
                "" | "bearer" => "Bearer".to_owned(),
                "mac" => "MAC".to_owned(),
                "basic" => "Basic".to_owned(),
                _ => t.token_type.clone(),
            };
            format!("{token_type} {}", t.access_token)
        })
    }

    fn client(&self) -> Client {
        let mut transport = new_transport("vm_oauth_client");
        if let Some(url) = &self.proxy_url {
            transport.proxy = Proxy::Url(url.clone());
        }
        let transport: Arc<dyn RoundTripper> = self.auth_config.new_round_tripper(transport);
        Client::new(transport)
    }

    fn token(&self) -> Result<Token> {
        let mut state = self.state.lock();
        if !self.client_secret_file.is_empty() {
            let secret = read_password_from_file_or_http(&self.client_secret_file).with_context(|| {
                format!("cannot read OAuth2 secret from {}", Quoted(&redact::url(&self.client_secret_file)))
            })?;
            if secret != state.client_secret {
                state.client_secret = secret;
                state.token = None;
            }
        }
        if let Some(token) = &state.token
            && token.expiry.is_none_or(|e| clock::now_secs() + EXPIRY_DELTA_SECS < e)
        {
            return Ok(token.clone());
        }
        let client = state.client.get_or_insert_with(|| self.client()).clone();
        // The endpoint may want the credentials in the header or in the body; try both once.
        let first = state.in_params.unwrap_or(false);
        let mut result = self.request_token(&client, &state.client_secret, first).map(|t| (t, first));
        if result.is_err() && state.in_params.is_none() {
            result = self.request_token(&client, &state.client_secret, true).map(|t| (t, true));
        }
        let (token, in_params) = result?;
        state.in_params = Some(in_params);
        state.token = Some(token.clone());
        Ok(token)
    }

    fn request_token(&self, client: &Client, secret: &str, in_params: bool) -> Result<Token> {
        let c = &self.config;
        let mut form = Values::default();
        form.add("grant_type", "client_credentials");
        if !c.scopes.is_empty() {
            form.add("scope", &c.scopes.join(" "));
        }
        for (k, v) in &c.endpoint_params {
            if k == "grant_type" {
                bail!("oauth2: cannot overwrite parameter {}", Quoted(k));
            }
            form.set(k, v);
        }
        if in_params {
            form.set("client_id", &c.client_id);
            if !secret.is_empty() {
                form.set("client_secret", secret);
            }
        }
        let mut request = Request::new("POST", &c.token_url)?.with_body(form.encode().into_bytes());
        request.headers.set("Content-Type", "application/x-www-form-urlencoded");
        if !in_params {
            let creds = format!("{}:{}", query_escape(&c.client_id), query_escape(secret));
            request.headers.set("Authorization", &format!("Basic {}", STANDARD.encode(creds)));
        }
        for (k, v) in &self.token_url_headers {
            if k == "Host" {
                request.host.clone_from(v);
            } else {
                request.headers.set(k, v);
            }
        }
        let response = client.send(request).context("oauth2: cannot fetch token")?;
        let status = response.status;
        let content_type = response.headers.value("Content-Type").split(';').next().unwrap_or("").trim().to_owned();
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(response.body, 1 << 20), &mut body)
            .context("oauth2: cannot fetch token")?;
        parse_token(status, &content_type, &body, &self.secrets_sent(secret))
    }

    /// The secrets of a token request, in the forms an endpoint may send them back.
    fn secrets_sent(&self, client_secret: &str) -> Vec<String> {
        let params = self.config.endpoint_params.iter().filter(|(k, v)| {
            let has_credentials = |v| matches!(redact::query_value(v, &redact::is_secret_name, ""), Cow::Owned(_));
            redact::is_secret_name(k.as_bytes()) || has_credentials(v)
        });
        let headers = self.token_url_headers.iter().filter(|(k, _)| redact::is_secret_header(k));
        let basic = format!("{}:{}", query_escape(&self.config.client_id), query_escape(client_secret));
        let values = params.map(|(_, v)| v.as_str()).chain(headers.map(|(_, v)| v.as_str()));
        values
            .chain([client_secret])
            .filter(|v| !v.is_empty())
            .flat_map(|v| [v.to_owned(), query_escape(v)])
            .chain([STANDARD.encode(basic)])
            .collect()
    }
}

fn parse_token(status: u16, content_type: &str, body: &[u8], secrets: &[String]) -> Result<Token> {
    let failed = !(200..300).contains(&status);
    // Unlike Go, nothing from the response which may hold a secret is echoed: the body is only
    // measured, and the error fields are hidden if the endpoint reflects the request there.
    let shown = |s: &str| {
        let text = if secrets.iter().any(|secret| s.contains(secret.as_str())) { "<secret>" } else { s };
        Quoted(text).to_string()
    };
    let retrieve_error = |code: &str, description: &str| {
        if code.is_empty() {
            let text = crate::httpserver::status_text(status);
            anyhow!("oauth2: cannot fetch token: {status} {text}\nResponse: {} bytes", body.len())
        } else if description.is_empty() {
            anyhow!("oauth2: {}", shown(code))
        } else {
            anyhow!("oauth2: {} {}", shown(code), shown(description))
        }
    };
    let (access_token, token_type, expires_in, code, description) =
        if matches!(content_type, "application/x-www-form-urlencoded" | "text/plain") {
            let values = Values::parse(&String::from_utf8_lossy(body));
            let get = |k: &str| values.get(k).to_owned();
            let expires_in = values.get("expires_in").parse::<i64>().unwrap_or(0);
            (get("access_token"), get("token_type"), expires_in, get("error"), get("error_description"))
        } else {
            let json: serde_json::Value = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(_) if failed => return Err(retrieve_error("", "")),
                Err(e) => bail!("oauth2: cannot parse json: {e}"),
            };
            let get = |k: &str| json.get(k).and_then(|v| v.as_str()).unwrap_or("").to_owned();
            // Some servers send `expires_in` as a string.
            let expires_in = json
                .get("expires_in")
                .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            (get("access_token"), get("token_type"), expires_in, get("error"), get("error_description"))
        };
    if failed || !code.is_empty() {
        return Err(retrieve_error(&code, &description));
    }
    if access_token.is_empty() {
        bail!("oauth2: server response missing access_token");
    }
    let expiry = (expires_in > 0).then(|| clock::now_secs().saturating_add(expires_in.unsigned_abs()));
    Ok(Token { access_token, token_type, expiry })
}
