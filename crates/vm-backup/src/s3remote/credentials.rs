//! The credential chain of the AWS SDK: environment, web identity, profiles, containers and instance metadata.
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use parking_lot::Mutex;
use vm_http::awsapi::{SigningCredentials, hash_hex, sign_all_headers, xml};
use vm_http::client::Request;
use vm_http::url::{Url, Values};
use vm_runtime::clock;
use vm_util::timeutil::parse_time_msec;

use super::shared_config::{Env, Section, SharedConfig, get, static_keys};
use crate::net::HttpClient;

/// Credentials are renewed this long before they expire.
const EXPIRY_WINDOW_MILLIS: i64 = 5 * 60 * 1000;
const STS_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_TIMEOUT: Duration = Duration::from_secs(5);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ATTEMPTS: u32 = 3;
const DEFAULT_METADATA_ENDPOINT: &str = "http://169.254.169.254";

#[derive(Clone, Default, PartialEq)]
pub(super) struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    pub token: String,
    /// Unix milliseconds; `None` if they don't expire.
    pub expiration: Option<i64>,
}

impl Credentials {
    pub fn signing(&self) -> SigningCredentials<'_> {
        SigningCredentials { access_key: &self.access_key, secret_key: &self.secret_key, token: &self.token }
    }

    fn expires_within(&self, millis: i64) -> bool {
        self.expiration.is_some_and(|e| e - clock::now_millis() <= millis)
    }
}

/// Where credentials come from.
#[derive(Debug, PartialEq)]
enum Source {
    Static([String; 3]),
    WebIdentity { token_file: String, role_arn: String, session_name: String },
    AssumeRole { source: Box<Source>, role_arn: String, session_name: String, external_id: String, duration: u64 },
    Process(String),
    Http { url: String, token: String, token_file: String },
    InstanceMetadata { endpoint: String, allow_v1: bool },
}

/// Obtains credentials and caches them until they expire.
pub(super) struct Provider {
    http: HttpClient,
    source: Source,
    sts_url: String,
    region: String,
    cached: Mutex<Option<Arc<Credentials>>>,
}

fn json_string(json: &serde_json::Value, name: &str) -> String {
    let object = json.as_object();
    let value = object.and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)));
    value.and_then(|(_, v)| v.as_str()).unwrap_or("").to_owned()
}

fn parse_expiration(s: &str) -> Result<Option<i64>> {
    if s.is_empty() {
        return Ok(None);
    }
    parse_time_msec(s).map(Some).map_err(|_| anyhow!("cannot parse the expiration time of {} bytes", s.len()))
}

/// Parses credentials from JSON. The errors don't quote the data, as it holds the credentials.
fn parse_json_credentials(data: &[u8], token_name: &str) -> Result<Credentials> {
    let json: serde_json::Value =
        serde_json::from_slice(data).map_err(|_| anyhow!("cannot parse {} bytes as JSON", data.len()))?;
    let code = json_string(&json, "Code");
    if !code.is_empty() && !code.eq_ignore_ascii_case("Success") {
        bail!("api error {code}: {}", json_string(&json, "Message"));
    }
    let creds = Credentials {
        access_key: json_string(&json, "AccessKeyId"),
        secret_key: json_string(&json, "SecretAccessKey"),
        token: json_string(&json, token_name),
        expiration: parse_expiration(&json_string(&json, "Expiration"))?,
    };
    if creds.access_key.is_empty() {
        bail!("missing AccessKeyId in {} bytes of the output", data.len());
    }
    if creds.secret_key.is_empty() {
        bail!("missing SecretAccessKey in {} bytes of the output", data.len());
    }
    Ok(creds)
}

/// The host of a credentials endpoint without TLS must be the local one or that of ECS and EKS.
fn check_container_url(url: &str) -> Result<()> {
    use std::net::{IpAddr, ToSocketAddrs};
    let parsed = Url::parse(url).map_err(|_| anyhow!("invalid URL in AWS_CONTAINER_CREDENTIALS_FULL_URI"))?;
    let host = parsed.hostname();
    if host.is_empty() {
        bail!("unable to parse host from local HTTP cred provider URL");
    }
    if parsed.scheme != "http" {
        return Ok(());
    }
    let is_allowed = |ip: IpAddr| {
        let known = ["169.254.170.2", "169.254.170.23", "fd00:ec2::23"];
        ip.is_loopback() || known.iter().any(|k| k.parse() == Ok(ip))
    };
    let addrs: Vec<IpAddr> = (host, 80)
        .to_socket_addrs()
        .with_context(|| format!("failed to resolve host {host:?}"))?
        .map(|a| a.ip())
        .collect();
    if !addrs.into_iter().all(is_allowed) {
        bail!("invalid endpoint host, {host:?}, only loopback/ecs/eks hosts are allowed");
    }
    Ok(())
}

fn container_source(env: Env<'_>) -> Result<Option<Source>> {
    let url = if let Some(path) = env("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI") {
        format!("http://169.254.170.2{path}")
    } else if let Some(url) = env("AWS_CONTAINER_CREDENTIALS_FULL_URI") {
        check_container_url(&url)?;
        url
    } else {
        return Ok(None);
    };
    let token = env("AWS_CONTAINER_AUTHORIZATION_TOKEN").unwrap_or_default();
    let token_file = env("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE").unwrap_or_default();
    Ok(Some(Source::Http { url, token, token_file }))
}

fn metadata_source(env: Env<'_>, section: &Section) -> Result<Source> {
    if env("AWS_EC2_METADATA_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        bail!("access disabled to EC2 IMDS via client option, or \"AWS_EC2_METADATA_DISABLED\" environment variable");
    }
    let setting = |name: &str, key: &str| env(name).unwrap_or_else(|| get(section, key).to_owned());
    let endpoint = match setting("AWS_EC2_METADATA_SERVICE_ENDPOINT", "ec2_metadata_service_endpoint") {
        e if e.is_empty() => DEFAULT_METADATA_ENDPOINT.to_owned(),
        e => e.trim_end_matches('/').to_owned(),
    };
    let v1_disabled = setting("AWS_EC2_METADATA_V1_DISABLED", "ec2_metadata_v1_disabled");
    Ok(Source::InstanceMetadata { endpoint, allow_v1: !v1_disabled.eq_ignore_ascii_case("true") })
}

fn env_keys(env: Env<'_>) -> Option<Source> {
    let first = |names: [&str; 2]| names.iter().find_map(|name| env(name));
    let access_key = first(["AWS_ACCESS_KEY_ID", "AWS_ACCESS_KEY"])?;
    let secret_key = first(["AWS_SECRET_ACCESS_KEY", "AWS_SECRET_KEY"])?;
    Some(Source::Static([access_key, secret_key, env("AWS_SESSION_TOKEN").unwrap_or_default()]))
}

/// The source for the profile `name`. `seen` holds the profiles which refer to it by `source_profile`.
fn profile_source(config: &SharedConfig, name: &str, env: Env<'_>, seen: &mut Vec<String>) -> Result<Source> {
    let empty = Section::new();
    let section = match config.profile(name) {
        Some(section) => section,
        None if seen.is_empty() => &empty,
        None => bail!("failed to get shared config profile, {name}"),
    };
    let keys = static_keys(name, section)?.map(|keys| Source::Static(keys.map(str::to_owned)));
    // A role of a profile which was seen already refers to the credentials next to it.
    let is_repeated = seen.iter().any(|s| s == name);
    let value = |key: &str| if is_repeated { "" } else { get(section, key) };
    let role_arn = value("role_arn");
    let (source_profile, credential_source) = (value("source_profile"), value("credential_source"));
    let (process, token_file) = (get(section, "credential_process"), get(section, "web_identity_token_file"));
    let kinds = [source_profile, credential_source, process, token_file];
    if kinds.iter().filter(|k| !k.is_empty()).count() > 1 {
        bail!(
            "only one credential type may be specified per profile: source profile, credential source, credential process, web identity token"
        );
    }
    for (kind, value) in ["source_profile", "credential_source", "", "web_identity_token_file"].iter().zip(kinds) {
        if !kind.is_empty() && !value.is_empty() && role_arn.is_empty() {
            bail!("credential type {kind} requires role_arn, profile {name}");
        }
    }
    let session_name = value("role_session_name").to_owned();
    let source = if !source_profile.is_empty() {
        seen.push(name.to_owned());
        profile_source(config, source_profile, env, seen)
            .with_context(|| format!("failed to load assume role {role_arn}, of profile {source_profile}"))?
    } else if let Some(keys) = keys {
        keys
    } else if !credential_source.is_empty() {
        match credential_source {
            "Ec2InstanceMetadata" => metadata_source(env, section)?,
            "Environment" => env_keys(env).context("missing credentials in the environment")?,
            "EcsContainer" => container_source(env)?.context(
                "EcsContainer was specified as the credential_source, but neither 'AWS_CONTAINER_CREDENTIALS_RELATIVE_URI' or AWS_CONTAINER_CREDENTIALS_FULL_URI' was set",
            )?,
            _ => bail!(
                "credential_source values must be EcsContainer, Ec2InstanceMetadata, or Environment"
            ),
        }
    } else if !token_file.is_empty() {
        return Ok(Source::WebIdentity {
            token_file: token_file.to_owned(),
            role_arn: role_arn.to_owned(),
            session_name,
        });
    } else if ["sso_session", "sso_start_url", "login_session"].iter().any(|key| section.contains_key(*key)) {
        bail!("the profile {name} uses SSO or a login session, which isn't supported");
    } else if !process.is_empty() {
        Source::Process(process.to_owned())
    } else if let Some(source) = container_source(env)? {
        source
    } else {
        metadata_source(env, section)?
    };
    if role_arn.is_empty() {
        return Ok(source);
    }
    if !value("mfa_serial").is_empty() {
        bail!("assume role with MFA enabled, but AssumeRoleTokenProvider session option not set.");
    }
    // Shorter durations are ignored by the SDK.
    let duration = value("duration_seconds").parse().ok().filter(|d| *d >= 16 * 60).unwrap_or(15 * 60);
    Ok(Source::AssumeRole {
        source: Box::new(source),
        role_arn: role_arn.to_owned(),
        session_name,
        external_id: value("external_id").to_owned(),
        duration,
    })
}

/// The domain of the AWS partition with `region`.
pub(super) fn dns_suffix(region: &str) -> &'static str {
    match region {
        r if r.starts_with("cn-") => "amazonaws.com.cn",
        r if r.starts_with("eusc-") => "amazonaws.eu",
        r if r.starts_with("us-iso-") => "c2s.ic.gov",
        r if r.starts_with("us-isob-") => "sc2s.sgov.gov",
        _ => "amazonaws.com",
    }
}

impl Provider {
    /// Chooses the source of the credentials. `profile` is the one given explicitly, else `""`.
    pub fn new(
        http: HttpClient,
        config: &SharedConfig,
        explicit_profile: &str,
        profile: &str,
        region: &str,
        env: Env<'_>,
    ) -> Result<Provider> {
        let source = if explicit_profile.is_empty()
            && let Some(keys) = env_keys(env)
        {
            keys
        } else if explicit_profile.is_empty()
            && let Some(token_file) = env("AWS_WEB_IDENTITY_TOKEN_FILE")
        {
            Source::WebIdentity {
                token_file,
                role_arn: env("AWS_ROLE_ARN").context("role ARN is not set")?,
                session_name: env("AWS_ROLE_SESSION_NAME").unwrap_or_default(),
            }
        } else {
            profile_source(config, profile, env, &mut Vec::new())?
        };
        let sts_url = env("AWS_ENDPOINT_URL_STS")
            .or_else(|| env("AWS_ENDPOINT_URL"))
            .unwrap_or_else(|| format!("https://sts.{region}.{}/", dns_suffix(region)));
        Ok(Provider { http, source, sts_url, region: region.to_owned(), cached: Mutex::new(None) })
    }

    pub fn credentials(&self) -> Result<Arc<Credentials>> {
        let mut cached = self.cached.lock();
        if let Some(creds) = cached.as_ref()
            && !creds.expires_within(EXPIRY_WINDOW_MILLIS)
        {
            return Ok(Arc::clone(creds));
        }
        match self.fetch(&self.source) {
            Ok(creds) => Ok(Arc::clone(cached.insert(Arc::new(creds)))),
            Err(e) => match cached.as_ref().filter(|creds| !creds.expires_within(0)) {
                Some(creds) => Ok(Arc::clone(creds)),
                None => Err(e.context("get identity: get credentials: failed to refresh cached credentials")),
            },
        }
    }

    /// Forgets the credentials, as the server says that they are expired.
    pub fn invalidate(&self) {
        *self.cached.lock() = None;
    }

    fn fetch(&self, source: &Source) -> Result<Credentials> {
        match source {
            Source::Static([access_key, secret_key, token]) => Ok(Credentials {
                access_key: access_key.clone(),
                secret_key: secret_key.clone(),
                token: token.clone(),
                expiration: None,
            }),
            Source::WebIdentity { token_file, role_arn, session_name } => {
                let token = std::fs::read_to_string(token_file).with_context(|| {
                    format!("failed to retrieve jwt from provide source, unable to read file at {token_file}")
                })?;
                let session_name = session_name_or(session_name, "");
                let args = [
                    ("Action", "AssumeRoleWithWebIdentity"),
                    ("RoleArn", role_arn),
                    ("RoleSessionName", &session_name),
                    ("WebIdentityToken", &token),
                ];
                self.call_sts(&args, None).context("failed to retrieve credentials")
            }
            Source::AssumeRole { source, role_arn, session_name, external_id, duration } => {
                let creds = self.fetch(source)?;
                let (duration, session_name) = (duration.to_string(), session_name_or(session_name, "aws-go-sdk-"));
                let mut args = vec![
                    ("Action", "AssumeRole"),
                    ("DurationSeconds", duration.as_str()),
                    ("RoleArn", role_arn),
                    ("RoleSessionName", &session_name),
                ];
                if !external_id.is_empty() {
                    args.push(("ExternalId", external_id));
                }
                self.call_sts(&args, Some(&creds))
            }
            Source::Process(command) => run_credential_process(command),
            Source::Http { url, token, token_file } => {
                let token = if token_file.is_empty() {
                    token.clone()
                } else {
                    std::fs::read_to_string(token_file)
                        .with_context(|| format!("failed to read authorization token from {token_file}"))?
                };
                if token.contains(['\r', '\n']) {
                    bail!("authorization token contains invalid newline sequence");
                }
                let what = "failed to load credentials";
                let request = || {
                    let mut request = Request::get(url).map_err(|_| anyhow!("cannot parse the endpoint"))?;
                    if !token.is_empty() {
                        request.headers.set("Authorization", &token);
                    }
                    request.headers.set("Accept", "application/json");
                    Ok(request)
                };
                parse_json_credentials(&self.fetch_metadata(request).context(what)?, "Token").context(what)
            }
            Source::InstanceMetadata { endpoint, allow_v1 } => self.instance_credentials(endpoint, *allow_v1),
        }
    }

    fn instance_credentials(&self, endpoint: &str, allow_v1: bool) -> Result<Credentials> {
        let token = self.instance_metadata_token(endpoint);
        let token = if allow_v1 { token.unwrap_or_default() } else { token.context("failed to get API token")? };
        let get = |path: &str| {
            self.fetch_metadata(|| {
                let mut request =
                    Request::get(&format!("{endpoint}/latest/meta-data/iam/security-credentials/{path}"))?;
                if !token.is_empty() {
                    request.headers.set("X-Aws-Ec2-Metadata-Token", &token);
                }
                Ok(request)
            })
        };
        let roles = get("").context("no EC2 IMDS role found")?;
        let roles = String::from_utf8_lossy(&roles).into_owned();
        let role = roles.lines().next().filter(|r| !r.is_empty()).context("unexpected empty EC2 IMDS role list")?;
        let what = || format!("failed to get {role} EC2 IMDS role credentials");
        parse_json_credentials(&get(role).with_context(what)?, "Token").with_context(what)
    }

    /// The session token of IMDSv2.
    fn instance_metadata_token(&self, endpoint: &str) -> Result<String> {
        let mut request = Request::new("PUT", &format!("{endpoint}/latest/api/token"))?;
        request.headers.set("X-Aws-Ec2-Metadata-Token-Ttl-Seconds", "300");
        let (response, body) = self.http.fetch(request, METADATA_TIMEOUT)?;
        if response.status != 200 {
            bail!("unexpected status code {}", response.status);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    /// Requests a local metadata service.
    fn fetch_metadata(&self, request: impl Fn() -> Result<Request>) -> Result<Vec<u8>> {
        self.with_retries(|| {
            let (response, body) = self.http.fetch(request()?, METADATA_TIMEOUT)?;
            // The body may hold credentials.
            if response.status != 200 {
                bail!("http response error StatusCode: {}, response body: {} bytes", response.status, body.len());
            }
            Ok(body)
        })
    }

    fn with_retries<T>(&self, f: impl Fn() -> Result<T>) -> Result<T> {
        let mut attempt = 1;
        loop {
            match f() {
                Err(e) if attempt < MAX_ATTEMPTS && !e.is::<Permanent>() => {
                    self.http.ctx.sleep(Duration::from_millis(100 << attempt))?;
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    fn call_sts(&self, args: &[(&str, &str)], creds: Option<&Credentials>) -> Result<Credentials> {
        let action = args[0].1;
        let mut form = Values::default();
        form.set("Version", "2011-06-15");
        for (name, value) in args {
            form.set(name, value);
        }
        let body = form.encode();
        let call = || {
            let mut request = Request::new("POST", &self.sts_url)
                .map_err(|_| anyhow!("cannot parse the STS endpoint"))?
                .with_body(body.clone().into_bytes());
            request.headers.set("Content-Type", "application/x-www-form-urlencoded");
            if let Some(creds) = creds {
                let hash = hash_hex(body.as_bytes());
                sign_all_headers(&mut request, "sts", &self.region, &hash, creds.signing(), clock::now_secs());
            }
            let (response, data) = self.http.fetch(request, STS_TIMEOUT)?;
            parse_sts_response(action, response.status, &data)
        };
        self.with_retries(call).with_context(|| format!("operation error STS: {action}"))
    }
}

/// An error which another attempt can't fix.
#[derive(Debug)]
struct Permanent(String);

impl std::fmt::Display for Permanent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Permanent {}

fn session_name_or(name: &str, prefix: &str) -> String {
    if name.is_empty() { format!("{prefix}{}", clock::now_nanos()) } else { name.to_owned() }
}

/// The errors don't quote the response, as it holds the credentials.
fn parse_sts_response(action: &str, status: u16, data: &[u8]) -> Result<Credentials> {
    let root = xml::parse(data).map_err(|_| anyhow!("cannot parse {} bytes as XML", data.len()));
    if status != 200 {
        let root = root.unwrap_or_default();
        let (code, message) = (root.text_at(&["Error", "Code"]), root.text_at(&["Error", "Message"]));
        let id = root.text_at(&["RequestId"]);
        let text = format!("https response error StatusCode: {status}, RequestID: {id}, api error {code}: {message}");
        let is_temporary = status >= 500 || status == 429 || matches!(code, "InvalidIdentityToken" | "Throttling");
        return Err(if is_temporary { anyhow!(text) } else { Permanent(text).into() });
    }
    let root = root?;
    let creds =
        root.find(&[&format!("{action}Result"), "Credentials"]).context("response did not contain credentials")?;
    let text = |name: &str| creds.text_at(&[name]).to_owned();
    Ok(Credentials {
        access_key: text("AccessKeyId"),
        secret_key: text("SecretAccessKey"),
        token: text("SessionToken"),
        expiration: parse_expiration(&text("Expiration"))?,
    })
}

/// Runs the `credential_process` of a profile.
fn run_credential_process(command: &str) -> Result<Credentials> {
    let mut child = Command::new("sh")
        .args(["-c", command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("error in credential_process")?;
    let stdout = child.stdout.take();
    let deadline = Instant::now() + PROCESS_TIMEOUT;
    // The pipe could fill up, so it is read meanwhile.
    let reader = std::thread::Builder::new().name("credential-process".into()).spawn(move || {
        let mut out = Vec::new();
        stdout.map_or(Ok(0), |stdout| stdout.take(1 << 20).read_to_end(&mut out)).map(|_| out)
    });
    let reader = reader.context("cannot start a thread")?;
    let status = loop {
        if let Some(status) = child.try_wait().context("error in credential_process")? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("credential process timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if !status.success() {
        bail!("error in credential_process: {status}");
    }
    let out = reader.join().map_err(|_| anyhow!("cannot read the output"))?.context("cannot read the output")?;
    let version = serde_json::from_slice::<serde_json::Value>(&out).ok().and_then(|v| v["Version"].as_i64());
    if version != Some(1) {
        bail!("wrong version in process output (not 1)");
    }
    parse_json_credentials(&out, "SessionToken")
}

#[cfg(test)]
mod tests;
