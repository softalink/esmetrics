//! Turning the settings into a [`Config`] which yields headers and TLS settings.
use std::fmt::Write;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use esm_runtime::fscore::get_filepath;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{clock, redact, warnf};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use xxhash_rust::xxh64::{Xxh64, xxh64};

use super::config::{Authorization, BasicAuthConfig, OAuth2Config, Secret, TlsConfig};
use super::oauth2::OAuth2TokenSource;
use crate::client::{Request, read_file_or_http, read_password_from_file_or_http};
use crate::headers::{Headers, canonical_header_key};
use crate::netutil::tls::parse_tls_version;
use crate::tls::{CertPool, GetClientCertificate, TlsConfig as ClientTlsConfig, x509_key_pair};

type Getter<T> = Arc<dyn Fn() -> Result<T> + Send + Sync>;

/// Caches the value or the error of `f` for up to a second, to save the work of reading and
/// parsing files and of requesting tokens.
fn cached<T: Clone + Send + 'static>(f: impl Fn() -> Result<T> + Send + Sync + 'static) -> Getter<T> {
    let cache: Mutex<(u64, Option<Result<T, String>>)> = Mutex::new((0, None));
    Arc::new(move || {
        let mut cache = cache.lock();
        let value = match &cache.1 {
            Some(value) if clock::now_secs() <= cache.0 => value.clone(),
            _ => {
                let value = f().map_err(|e| format!("{e:#}"));
                *cache = (clock::now_secs() + 1, Some(value.clone()));
                value
            }
        };
        value.map_err(|e| anyhow!(e))
    })
}

/// The auth, TLS and header settings of a client.
///
/// Two configs with the same [`Display`](std::fmt::Display) output are equal.
pub struct Config {
    has_tls_config: bool,
    tls_server_name: String,
    tls_insecure_skip_verify: bool,
    tls_min_version: u16,
    pub(super) get_tls_config: Getter<Arc<ClientTlsConfig>>,
    tls_root_ca_digest: String,
    pub(super) get_tls_cert: Option<GetClientCertificate>,
    tls_cert_digest: String,
    get_auth_header: Option<Getter<String>>,
    auth_header_digest: String,
    headers: Vec<(String, String)>,
    pub(super) headers_digest: String,
}

impl std::fmt::Display for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "AuthHeader={}, Headers={}, TLSRootCA={}, TLSCert={}, TLSServerName={}, TLSInsecureSkipVerify={}, TLSMinVersion={}",
            self.auth_header_digest,
            self.headers_digest,
            self.tls_root_ca_digest,
            self.tls_cert_digest,
            self.tls_server_name,
            self.tls_insecure_skip_verify,
            self.tls_min_version
        )
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

/// Parses `Name: value` headers, canonicalizing the names.
pub(super) fn parse_headers(headers: &[String]) -> Result<Vec<(String, String)>> {
    headers
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let Some((k, v)) = h.split_once(':') else {
                // The header itself isn't printed, as it may hold a credential.
                bail!("missing ':' in header number {}; expecting \"key: value\" format", i + 1);
            };
            Ok((canonical_header_key(k.trim()), v.trim().to_owned()))
        })
        .collect()
}

impl Config {
    /// Whether there is a `tls_config`, even an empty one.
    pub fn has_tls_config(&self) -> bool {
        self.has_tls_config
    }

    /// The configured headers, without `Authorization`, as `Name: value\r\n` lines.
    pub fn headers_no_auth_string(&self) -> String {
        self.headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect()
    }

    /// The configured headers, without `Authorization`.
    pub fn http_headers_no_auth(&self) -> Headers {
        let mut headers = Headers::new();
        for (k, v) in &self.headers {
            headers.add(k, v);
        }
        headers
    }

    /// Adds the configured headers, and the `Authorization` one if `set_auth_header`, to `request`.
    pub fn set_headers(&self, request: &mut Request, set_auth_header: bool) -> Result<()> {
        // With a server name set the request likely goes to an IP address, and users expect
        // the name as its Host.
        if !self.tls_server_name.is_empty() {
            request.host.clone_from(&self.tls_server_name);
        }
        for (k, v) in &self.headers {
            if k == "Host" {
                request.host.clone_from(v);
            } else {
                request.headers.set(k, v);
            }
        }
        if set_auth_header {
            let auth = self.get_auth_header().context("failed to obtain Authorization request header")?;
            if !auth.is_empty() {
                request.headers.set("Authorization", &auth);
            }
        }
        Ok(())
    }

    /// The value of the `Authorization` header; empty if there is none.
    pub fn get_auth_header(&self) -> Result<String> {
        self.get_auth_header.as_ref().map_or_else(|| Ok(String::new()), |f| f())
    }

    pub fn get_tls_config(&self) -> Result<Arc<ClientTlsConfig>> {
        (self.get_tls_config)()
    }
}

/// The inputs of [`Options::new_config`].
#[derive(Clone, Default)]
pub struct Options {
    /// Where the relative file paths start; the current directory if empty.
    pub base_dir: String,
    pub authorization: Option<Authorization>,
    pub basic_auth: Option<BasicAuthConfig>,
    pub bearer_token: String,
    pub bearer_token_file: String,
    pub oauth2: Option<OAuth2Config>,
    pub tls_config: Option<TlsConfig>,
    /// `Name: value` headers.
    pub headers: Vec<String>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Only the names of the headers: any of their values may be a credential.
        let headers: Vec<&str> = self.headers.iter().filter_map(|h| h.split_once(':').map(|(name, _)| name)).collect();
        f.debug_struct("Options")
            .field("base_dir", &self.base_dir)
            .field("authorization", &self.authorization)
            .field("basic_auth", &self.basic_auth)
            .field("bearer_token", &(!self.bearer_token.is_empty()).then_some("<secret>"))
            .field("bearer_token_file", &redact::url(&self.bearer_token_file))
            .field("oauth2", &self.oauth2)
            .field("tls_config", &self.tls_config)
            .field("header_names", &headers)
            .finish()
    }
}

/// A file path or url inside a digest: quoted, and with any credentials replaced by their digest.
pub(crate) fn secret_path(path: &str) -> String {
    let shown = redact::url(path);
    if shown == path {
        return Quoted(path).to_string();
    }
    format!("{} {}", Quoted(&shown), secret_digest(path))
}

/// The `Authorization` source and a digest which changes whenever its settings do.
#[derive(Default)]
struct Auth {
    get: Option<Getter<String>>,
    digest: String,
}

fn fixed_auth(header: String, digest: String) -> Auth {
    Auth { get: Some(Arc::new(move || Ok(header.clone()))), digest }
}

/// Stands for a secret in a digest: it changes with the secret without revealing it.
pub(super) fn secret_digest(secret: &str) -> String {
    if secret.is_empty() {
        return "\"\"".to_owned();
    }
    let hash = Sha256::digest(secret.as_bytes());
    hash[..16].iter().fold("sha256:".to_owned(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn optional_secret_digest(s: &Option<Secret>) -> String {
    secret_digest(s.as_ref().map_or("", |s| &s.0))
}

fn auth_from_authorization(base_dir: &str, az: &Authorization) -> Result<Auth> {
    let auth_type = if az.auth_type.is_empty() { "Bearer".to_owned() } else { az.auth_type.clone() };
    if az.credentials_file.is_empty() {
        let credentials = az.credentials.as_ref().map_or("", |s| &s.0);
        let digest =
            format!("custom(type={}, creds={})", Quoted(&az.auth_type), optional_secret_digest(&az.credentials));
        return Ok(fixed_auth(format!("{auth_type} {credentials}"), digest));
    }
    if az.credentials.is_some() {
        bail!(
            "both `credentials`=\"<secret>\" and `credentials_file`={} are set",
            Quoted(&redact::url(&az.credentials_file))
        );
    }
    let path = get_filepath(base_dir, &az.credentials_file);
    let digest = format!("custom(type={}, credsFile={})", Quoted(&az.auth_type), secret_path(&path));
    let name = az.credentials_file.clone();
    let get = move || {
        let token = read_password_from_file_or_http(&path).with_context(|| {
            format!("cannot read credentials from `credentials_file`={}", Quoted(&redact::url(&name)))
        })?;
        Ok(format!("{auth_type} {token}"))
    };
    Ok(Auth { get: Some(Arc::new(get)), digest })
}

const HTTP_CLIENT_DOCS: &str =
    "see https://docs.victoriametrics.com/victoriametrics/sd_configs/#http-api-client-options";

fn auth_from_basic_auth(base_dir: &str, ba: &BasicAuthConfig) -> Result<Auth> {
    let username = ba.username.clone();
    let mut username_file = ba.username_file.clone();
    let password = ba.password.as_ref().map_or_else(String::new, |s| s.0.clone());
    let mut password_file = ba.password_file.clone();
    if username.is_empty() && username_file.is_empty() && password.is_empty() && password_file.is_empty() {
        bail!(
            "missing `username`, `username_file`, `password` and `password_file` in `basic_auth` section; please specify at least one; {HTTP_CLIENT_DOCS}"
        );
    }
    if username.is_empty() && username_file.is_empty() {
        warnf!("missing `username` and `username_file` in `basic_auth` section; {}", HTTP_CLIENT_DOCS);
    }
    if !username.is_empty() && username.trim().is_empty() {
        warnf!(
            "`username` in `basic_auth` section is blank; it is possible to omit the `username` value if it is not needed"
        );
    }
    if username_file == "/dev/null" {
        warnf!(
            "`username_file` in `basic_auth` section points to /dev/null; it is possible to omit the `username_file` value if it is not needed"
        );
    }
    if !username.is_empty() && !username_file.is_empty() {
        bail!(
            "both `username` and `username_file` are set in `basic_auth` section; please specify only one; {HTTP_CLIENT_DOCS}"
        );
    }
    if !password.is_empty() && !password_file.is_empty() {
        bail!(
            "both `password` and `password_file` are set in `basic_auth` section; please specify only one; {HTTP_CLIENT_DOCS}"
        );
    }
    for file in [&mut username_file, &mut password_file] {
        if !file.is_empty() {
            *file = get_filepath(base_dir, file);
        }
    }
    let digest = format!(
        "basic(username={}, usernameFile={}, password={}, passwordFile={})",
        Quoted(&username),
        secret_path(&username_file),
        secret_digest(&password),
        secret_path(&password_file)
    );
    let get = move || {
        let read = |file: &str, value: &str, what: &str| -> Result<String> {
            if file.is_empty() {
                return Ok(value.to_owned());
            }
            read_password_from_file_or_http(file)
                .with_context(|| format!("cannot read {what} from `{what}_file`={}", Quoted(&redact::url(file))))
        };
        let user = read(&username_file, &username, "username")?;
        let pass = read(&password_file, &password, "password")?;
        Ok(format!("Basic {}", STANDARD.encode(format!("{user}:{pass}"))))
    };
    Ok(Auth { get: Some(Arc::new(get)), digest })
}

fn auth_from_bearer_token_file(base_dir: &str, file: &str) -> Auth {
    let path = get_filepath(base_dir, file);
    let digest = format!("bearer(tokenFile={})", secret_path(&path));
    let file = file.to_owned();
    let get = move || {
        let token = read_password_from_file_or_http(&path).with_context(|| {
            format!("cannot read bearer token from `bearer_token_file`={}", Quoted(&redact::url(&file)))
        })?;
        Ok(format!("Bearer {token}"))
    };
    Auth { get: Some(Arc::new(get)), digest }
}

fn auth_from_oauth2(base_dir: &str, o: &OAuth2Config) -> Result<Auth> {
    let source = OAuth2TokenSource::new(base_dir, o)?;
    let digest = format!("oauth2({source})");
    let get = move || source.auth_header();
    Ok(Auth { get: Some(Arc::new(get)), digest })
}

#[derive(Default)]
struct Tls {
    get_cert: Option<Getter<Arc<rustls::sign::CertifiedKey>>>,
    cert_digest: String,
    get_root_ca: Option<Getter<Arc<CertPool>>>,
    root_ca_digest: String,
    server_name: String,
    insecure_skip_verify: bool,
    min_version: u16,
}

fn tls_from_config(base_dir: &str, tc: &TlsConfig) -> Result<Tls> {
    let mut tls =
        Tls { server_name: tc.server_name.clone(), insecure_skip_verify: tc.insecure_skip_verify, ..Tls::default() };
    if !tc.key.is_empty() || !tc.cert.is_empty() {
        let cert = x509_key_pair(tc.cert.as_bytes(), tc.key.as_bytes())
            .context("cannot load TLS certificate from the provided `cert` and `key` values")?;
        let cert = Arc::new(cert);
        tls.get_cert = Some(Arc::new(move || Ok(Arc::clone(&cert))));
        let digest = xxh64(tc.key.as_bytes(), 0) ^ xxh64(tc.cert.as_bytes(), 0);
        tls.cert_digest = format!("digest(key+cert)={digest}");
    } else if !tc.cert_file.is_empty() || !tc.key_file.is_empty() {
        let cert_path = get_filepath(base_dir, &tc.cert_file);
        let key_path = get_filepath(base_dir, &tc.key_file);
        let (cert_name, key_name) = (tc.cert_file.clone(), tc.key_file.clone());
        tls.cert_digest = format!("certFile={}, keyFile={}", secret_path(&cert_name), secret_path(&key_name));
        // Re-read from disk, so that rotated certificates are picked up.
        tls.get_cert = Some(Arc::new(move || {
            let cert = read_file_or_http(&cert_path)
                .with_context(|| format!("cannot read TLS certificate from {}", Quoted(&redact::url(&cert_path))))?;
            let key = read_file_or_http(&key_path)
                .with_context(|| format!("cannot read TLS key from {}", Quoted(&redact::url(&key_path))))?;
            let pair = x509_key_pair(&cert, &key).with_context(|| {
                format!(
                    "cannot load TLS certificate from `cert_file`={}, `key_file`={}",
                    Quoted(&redact::url(&cert_name)),
                    Quoted(&redact::url(&key_name))
                )
            })?;
            Ok(Arc::new(pair))
        }));
    }
    if !tc.ca.is_empty() {
        let pool = Arc::new(CertPool::from_pem(tc.ca.as_bytes()).context("cannot parse data from `ca` value")?);
        tls.get_root_ca = Some(Arc::new(move || Ok(Arc::clone(&pool))));
        tls.root_ca_digest = format!("digest(CA)={}", xxh64(tc.ca.as_bytes(), 0));
    } else if !tc.ca_file.is_empty() {
        let path = get_filepath(base_dir, &tc.ca_file);
        let name = tc.ca_file.clone();
        tls.root_ca_digest = format!("caFile={}", secret_path(&name));
        tls.get_root_ca = Some(Arc::new(move || {
            let data = read_file_or_http(&path).context("cannot read `ca_file`")?;
            let pool = CertPool::from_pem(&data)
                .with_context(|| format!("cannot parse data read from `ca_file` {}", Quoted(&redact::url(&name))))?;
            Ok(Arc::new(pool))
        }));
    }
    tls.min_version = parse_tls_version(&tc.min_version).context("cannot parse `min_version`")?;
    if let Some(warning) = crate::tls::unsupported_version_warning(tls.min_version) {
        warnf!("`min_version: {}` in TLS config: {}", tc.min_version, warning);
    }
    Ok(tls)
}

impl Options {
    pub fn new_config(&self) -> Result<Config> {
        let base_dir = if self.base_dir.is_empty() { "." } else { &self.base_dir };
        let mut auth = Auth::default();
        if let Some(az) = &self.authorization {
            auth = auth_from_authorization(base_dir, az)?;
        }
        if let Some(ba) = &self.basic_auth {
            if auth.get.is_some() {
                bail!("cannot use both `authorization` and `basic_auth`");
            }
            auth = auth_from_basic_auth(base_dir, ba)?;
        }
        if !self.bearer_token_file.is_empty() {
            if auth.get.is_some() {
                bail!("cannot simultaneously use `authorization`, `basic_auth` and `bearer_token_file`");
            }
            if !self.bearer_token.is_empty() {
                bail!(
                    "both `bearer_token`=\"<secret>\" and `bearer_token_file`={} are set",
                    Quoted(&redact::url(&self.bearer_token_file))
                );
            }
            auth = auth_from_bearer_token_file(base_dir, &self.bearer_token_file);
        }
        if !self.bearer_token.is_empty() {
            if auth.get.is_some() {
                bail!("cannot simultaneously use `authorization`, `basic_auth` and `bearer_token`");
            }
            let digest = format!("bearer(token={})", secret_digest(&self.bearer_token));
            auth = fixed_auth(format!("Bearer {}", self.bearer_token), digest);
        }
        if let Some(o) = &self.oauth2 {
            if auth.get.is_some() {
                bail!("cannot simultaneously use `authorization`, `basic_auth, `bearer_token` and `oauth2`");
            }
            auth = auth_from_oauth2(base_dir, o).context("cannot initialize oauth2")?;
        }
        let tls = match &self.tls_config {
            Some(tc) => tls_from_config(base_dir, tc).context("cannot initialize tls")?,
            None => Tls::default(),
        };
        let headers = parse_headers(&self.headers).context("cannot parse headers")?;
        let mut digest = Xxh64::new(0);
        for (k, v) in &headers {
            for part in [k.as_bytes(), b"=", v.as_bytes(), b","] {
                digest.update(part);
            }
        }

        let get_cert: Option<GetClientCertificate> = tls.get_cert.map(|f| cached(move || f()));
        Ok(Config {
            has_tls_config: self.tls_config.is_some(),
            tls_server_name: tls.server_name.clone(),
            tls_insecure_skip_verify: tls.insecure_skip_verify,
            tls_min_version: tls.min_version,
            get_tls_config: tls_config_getter(
                tls.server_name,
                tls.insecure_skip_verify,
                tls.min_version,
                get_cert.clone(),
                tls.get_root_ca,
            ),
            tls_root_ca_digest: tls.root_ca_digest,
            get_tls_cert: get_cert,
            tls_cert_digest: tls.cert_digest,
            get_auth_header: auth.get.map(|f| cached(move || f())),
            auth_header_digest: auth.digest,
            headers,
            headers_digest: format!("digest(headers)={}", digest.digest()),
        })
    }
}

fn tls_config_getter(
    server_name: String,
    insecure_skip_verify: bool,
    min_version: u16,
    get_cert: Option<GetClientCertificate>,
    get_root_ca: Option<Getter<Arc<CertPool>>>,
) -> Getter<Arc<ClientTlsConfig>> {
    let is_default = server_name.is_empty()
        && !insecure_skip_verify
        && min_version == 0
        && get_cert.is_none()
        && get_root_ca.is_none();
    if is_default {
        // Shared by all the configs without TLS settings.
        static ZERO: LazyLock<Arc<ClientTlsConfig>> = LazyLock::new(Arc::default);
        return Arc::new(|| Ok(Arc::clone(&ZERO)));
    }
    cached(move || {
        let mut config = ClientTlsConfig::default();
        config.server_name.clone_from(&server_name);
        config.insecure_skip_verify = insecure_skip_verify;
        config.min_version = min_version;
        config.get_client_certificate.clone_from(&get_cert);
        if let Some(f) = &get_root_ca {
            config.root_cas = Some(f().context("cannot load root CAs")?);
        }
        Ok(Arc::new(config))
    })
}
