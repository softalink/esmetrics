//! Credentials for Azure Blob Storage: shared keys and the tokens of Microsoft Entra ID.
use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use parking_lot::Mutex;
use sha2::Sha256;
use vm_http::client::Request;
use vm_http::url::Values;
use vm_runtime::clock;
use vm_util::timeutil::civil_from_days;

use crate::net::HttpClient;

const STORAGE_RESOURCE: &str = "https://storage.azure.com";
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ATTEMPTS: u32 = 5;
/// Tokens are renewed this long before they expire.
const EXPIRY_WINDOW_SECS: i64 = 5 * 60;

/// The environment variable `name`, unless it is empty.
pub(super) type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// `http.TimeFormat`.
pub(super) fn format_http_date(unix_secs: u64) -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (days, secs) = (unix_secs / 86_400, unix_secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    let (weekday, month) = (WEEKDAYS[(days % 7) as usize], MONTHS[(m - 1) as usize]);
    format!("{weekday}, {d:02} {month} {y:04} {:02}:{:02}:{:02} GMT", secs / 3600, secs / 60 % 60, secs % 60)
}

/// The key of a storage account.
pub(super) struct SharedKey {
    account: String,
    key: Vec<u8>,
}

/// Azure sorts the names of headers without regard to `-`, with `_` before digits and letters.
fn header_sort_key(name: &str) -> (Vec<(u8, u8)>, &str) {
    let class = |c: u8| if c.is_ascii_alphabetic() { 2 } else { u8::from(c.is_ascii_digit()) };
    (name.bytes().filter(|c| *c != b'-').map(|c| (class(c), c)).collect(), name)
}

impl SharedKey {
    pub fn new(account: &str, key: &str) -> Result<SharedKey> {
        // The error of the decoder may tell a byte of the key.
        let key = STANDARD.decode(key).map_err(|_| anyhow!("decode account key: illegal base64 data"))?;
        Ok(SharedKey { account: account.to_owned(), key })
    }

    /// Adds the date and the `Authorization` header.
    pub fn sign(&self, request: &mut Request, unix_secs: u64) {
        request.headers.set("x-ms-date", &format_http_date(unix_secs));
        let string_to_sign = self.string_to_sign(request);
        let signature = STANDARD.encode(hmac(&self.key, string_to_sign.as_bytes()));
        request.headers.set("Authorization", &format!("SharedKey {}:{signature}", self.account));
    }

    /// See <https://docs.microsoft.com/en-us/rest/api/storageservices/authentication-for-the-azure-storage-services>
    fn string_to_sign(&self, request: &Request) -> String {
        let length = match request.body.as_ref().map_or(0, |b| b.len()) {
            0 => String::new(),
            n => n.to_string(),
        };
        let h = |name: &str| request.headers.value(name);
        let fields = [
            request.method.as_str(),
            h("Content-Encoding"),
            h("Content-Language"),
            &length,
            h("Content-MD5"),
            h("Content-Type"),
            // Empty date because x-ms-date is used.
            "",
            h("If-Modified-Since"),
            h("If-Match"),
            h("If-None-Match"),
            h("If-Unmodified-Since"),
            h("Range"),
        ];
        let mut headers: Vec<(String, &str)> = request
            .headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim()))
            .filter(|(name, _)| name.starts_with("x-ms-"))
            .collect();
        headers.sort_by(|a, b| header_sort_key(&a.0).cmp(&header_sort_key(&b.0)));
        let headers: Vec<String> = headers.into_iter().map(|(name, value)| format!("{name}:{value}")).collect();

        let path = match request.url.escaped_path() {
            p if p.is_empty() => "/".to_owned(),
            p => p,
        };
        let mut resource = format!("/{}{path}", self.account);
        let mut params: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, value) in request.url.query().iter() {
            params.entry(name.to_owned()).or_default().push(value.to_owned());
        }
        for (name, mut values) in params {
            values.sort();
            resource.push_str(&format!("\n{}:{}", name.to_lowercase(), values.join(",")));
        }
        format!("{}\n{}\n{resource}", fields.join("\n"), headers.join("\n"))
    }
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    // An HMAC accepts keys of any length.
    Hmac::<Sha256>::new_from_slice(key).map_or(Vec::new(), |mut h| {
        h.update(data);
        h.finalize().into_bytes().to_vec()
    })
}

/// A way to get a token.
#[derive(Clone, Debug, PartialEq)]
enum Method {
    /// A client secret from the environment.
    Environment { url: String, client_id: String, secret: String },
    /// A token of Kubernetes.
    WorkloadIdentity { url: String, client_id: String, token_file: String },
    /// The identity of a virtual machine or of an App Service.
    ManagedIdentity { url: String, header: (&'static str, String) },
}

/// `azidentity.DefaultAzureCredential` without the command line tools for developers.
pub(super) struct DefaultCredential {
    http: HttpClient,
    /// The methods with the names of their types in the SDK, or why they can't be used.
    methods: Vec<(&'static str, Result<Method, String>)>,
    cached: Mutex<Option<(String, i64)>>,
    /// Between the attempts.
    pub retry_delay: Duration,
}

fn token_url(env: Env<'_>) -> Result<String, String> {
    let tenant = env("AZURE_TENANT_ID").ok_or("missing environment variable AZURE_TENANT_ID")?;
    if !tenant.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')) {
        return Err("invalid tenantID".to_owned());
    }
    let host = env("AZURE_AUTHORITY_HOST").unwrap_or_else(|| "https://login.microsoftonline.com/".to_owned());
    Ok(format!("{}/{tenant}/oauth2/v2.0/token", host.trim_end_matches('/')))
}

fn environment(env: Env<'_>) -> Result<Method, String> {
    let url = token_url(env)?;
    let client_id = env("AZURE_CLIENT_ID").ok_or("missing environment variable AZURE_CLIENT_ID")?;
    if let Some(secret) = env("AZURE_CLIENT_SECRET") {
        return Ok(Method::Environment { url, client_id, secret });
    }
    if env("AZURE_CLIENT_CERTIFICATE_PATH").is_some() || env("AZURE_USERNAME").is_some() {
        return Err("client certificates and passwords of users aren't supported; use AZURE_CLIENT_SECRET".to_owned());
    }
    Err("incomplete environment variable configuration. Only AZURE_TENANT_ID and AZURE_CLIENT_ID are set".to_owned())
}

fn workload_identity(env: Env<'_>) -> Result<Method, String> {
    let get = |name: &str| env(name).ok_or_else(|| format!("no value for {name}. Check pod configuration"));
    let (client_id, token_file) = (get("AZURE_CLIENT_ID")?, get("AZURE_FEDERATED_TOKEN_FILE")?);
    Ok(Method::WorkloadIdentity { url: token_url(env)?, client_id, token_file })
}

fn managed_identity(env: Env<'_>) -> Result<Method, String> {
    let mut q = Values::default();
    q.set("resource", STORAGE_RESOURCE);
    if let Some(id) = env("AZURE_CLIENT_ID") {
        q.set("client_id", &id);
    }
    match (env("IDENTITY_ENDPOINT"), env("IDENTITY_HEADER")) {
        (Some(endpoint), Some(header)) if env("IDENTITY_SERVER_THUMBPRINT").is_none() => {
            q.set("api-version", "2019-08-01");
            Ok(Method::ManagedIdentity {
                url: format!("{endpoint}?{}", q.encode()),
                header: ("X-IDENTITY-HEADER", header),
            })
        }
        (Some(_), _) => Err("managed identities of Azure Arc and Service Fabric aren't supported".to_owned()),
        _ => {
            q.set("api-version", "2018-02-01");
            let host = env("AZURE_POD_IDENTITY_AUTHORITY_HOST");
            let host = host.as_deref().unwrap_or("http://169.254.169.254").trim_end_matches('/');
            Ok(Method::ManagedIdentity {
                url: format!("{host}/metadata/identity/oauth2/token?{}", q.encode()),
                header: ("Metadata", "true".to_owned()),
            })
        }
    }
}

impl DefaultCredential {
    /// Doesn't access the network.
    pub fn new(http: HttpClient, env: Env<'_>) -> Result<DefaultCredential> {
        let selected = env("AZURE_TOKEN_CREDENTIALS").unwrap_or_else(|| "prod".to_owned());
        type NewMethod = fn(Env<'_>) -> Result<Method, String>;
        let all: [(&'static str, NewMethod); 3] = [
            ("EnvironmentCredential", environment),
            ("WorkloadIdentityCredential", workload_identity),
            ("ManagedIdentityCredential", managed_identity),
        ];
        let is_selected = |name: &str| selected == "prod" || selected.eq_ignore_ascii_case(name);
        let methods: Vec<_> =
            all.iter().filter(|(name, _)| is_selected(name)).map(|(name, new)| (*name, new(env))).collect();
        if methods.is_empty() {
            bail!(
                "unsupported AZURE_TOKEN_CREDENTIALS value {selected:?}. Supported values are \"prod\", \"EnvironmentCredential\", \"WorkloadIdentityCredential\" and \"ManagedIdentityCredential\""
            );
        }
        Ok(DefaultCredential { http, methods, cached: Mutex::new(None), retry_delay: Duration::from_secs(1) })
    }

    pub fn token(&self) -> Result<String> {
        let mut cached = self.cached.lock();
        let now = clock::now_secs() as i64;
        if let Some((token, expiration)) = cached.as_ref()
            && expiration - now > EXPIRY_WINDOW_SECS
        {
            return Ok(token.clone());
        }
        let mut errors = Vec::new();
        for (name, method) in &self.methods {
            let result = match method {
                Ok(method) => self.fetch_with_retries(method),
                Err(e) => Err(anyhow!(e.clone())),
            };
            match result {
                Ok((token, lifetime)) => {
                    *cached = Some((token.clone(), now.saturating_add(lifetime)));
                    return Ok(token);
                }
                Err(e) => {
                    self.http.ctx.check()?;
                    errors.push(format!("\t{name}: {e:#}"));
                }
            }
        }
        bail!("DefaultAzureCredential: failed to acquire a token.\nAttempted credentials:\n{}", errors.join("\n"))
    }

    fn fetch_with_retries(&self, method: &Method) -> Result<(String, i64)> {
        let mut attempt = 1;
        loop {
            // The metadata service doesn't exist outside of Azure, so its absence must be found out fast.
            let is_local = matches!(method, Method::ManagedIdentity { .. });
            match self.fetch(method) {
                Err((e, is_temporary)) => {
                    if !is_temporary || is_local && attempt > 1 || attempt >= MAX_ATTEMPTS {
                        return Err(e);
                    }
                }
                Ok(token) => return Ok(token),
            }
            self.http.ctx.sleep(self.retry_delay * (1 << attempt))?;
            attempt += 1;
        }
    }

    /// Returns a token with its lifetime in seconds, or an error and whether it is temporary.
    fn fetch(&self, method: &Method) -> Result<(String, i64), (anyhow::Error, bool)> {
        let request = new_token_request(method).map_err(|e| (e, false))?;
        // The transport names the URL, which has no secrets.
        let (response, body) = self.http.fetch(request, TIMEOUT).map_err(|e| (e, true))?;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        if response.status != 200 {
            let is_temporary = response.status >= 500 || matches!(response.status, 404 | 408 | 410 | 429);
            // The description may reflect parts of the request, so only the code is shown.
            let code = json["error"].as_str().filter(|c| c.len() < 64).unwrap_or("unknown error");
            return Err((anyhow!("unexpected status code {}: {code:?}", response.status), is_temporary));
        }
        let number = |v: &serde_json::Value| v.as_str().map_or_else(|| v.as_i64(), |s| s.parse().ok());
        let until = |t: i64| t - clock::now_secs() as i64;
        let lifetime = number(&json["expires_in"]).or_else(|| number(&json["expires_on"]).map(until));
        match json["access_token"].as_str() {
            Some(token) if !token.is_empty() => Ok((token.to_owned(), lifetime.unwrap_or(0))),
            _ => Err((anyhow!("cannot parse the token response of {} bytes", body.len()), false)),
        }
    }
}

fn new_token_request(method: &Method) -> Result<Request> {
    let mut form = Values::default();
    let url = match method {
        Method::ManagedIdentity { url, header: (name, value) } => {
            let mut request = Request::get(url).map_err(|_| anyhow!("cannot parse the endpoint"))?;
            request.headers.set(name, value);
            return Ok(request);
        }
        Method::Environment { url, client_id, secret } => {
            form.set("client_id", client_id);
            form.set("client_secret", secret);
            url
        }
        Method::WorkloadIdentity { url, client_id, token_file } => {
            let token = std::fs::read_to_string(token_file).with_context(|| format!("cannot read {token_file:?}"))?;
            form.set("client_id", client_id);
            form.set("client_assertion", token.trim());
            form.set("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer");
            url
        }
    };
    form.set("grant_type", "client_credentials");
    form.set("scope", &format!("{STORAGE_RESOURCE}/.default"));
    let mut request = Request::new("POST", url)
        .map_err(|_| anyhow!("cannot parse AZURE_AUTHORITY_HOST"))?
        .with_body(form.encode().into_bytes());
    request.headers.set("Content-Type", "application/x-www-form-urlencoded");
    Ok(request)
}

#[cfg(test)]
mod tests;
