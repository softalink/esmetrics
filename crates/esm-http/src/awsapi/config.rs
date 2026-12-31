use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::{clock, panicf, redact};
use esm_util::timeutil;
use parking_lot::Mutex;
use yaml_rust2::Yaml;

use super::credentials_file::{read_aws_config_file, read_shared_credentials};
use super::sign::{new_signed_get_request_with_time, sign_request_with_time};
use super::xml;
use crate::client::{Client, Request, Response};
use crate::promauth::yaml;
use crate::url::query_escape;

/// Credentials are renewed this long before they expire.
const EXPIRY_DELTA_MILLIS: i64 = 10_000;

#[derive(Clone, Default, PartialEq)]
pub(super) struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub token: String,
    /// Unix milliseconds; `None` if they don't expire.
    pub expiration: Option<i64>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("access_key_id", &self.access_key_id)
            .field("expiration", &self.expiration)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
thread_local! {
    /// Environment variables replacing the process ones in tests.
    pub(super) static TEST_ENV: std::cell::RefCell<std::collections::HashMap<String, String>> = Default::default();
}

/// The environment variable, or `""`.
pub(super) fn getenv(name: &str) -> String {
    #[cfg(test)]
    if let Some(v) = TEST_ENV.with_borrow(|env| env.get(name).cloned()) {
        return v;
    }
    std::env::var(name).unwrap_or_default()
}

/// The settings given to [`Config::new`]; empty values take the defaults.
#[derive(Clone, Default)]
pub struct ConfigOptions {
    pub ec2_endpoint: String,
    pub sts_endpoint: String,
    pub region: String,
    pub role_arn: String,
    pub access_key: String,
    pub secret_key: String,
    /// `aps` if empty.
    pub service: String,
    /// A named profile of the shared credentials and config files.
    pub profile: String,
}

impl std::fmt::Debug for ConfigOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigOptions")
            .field("ec2_endpoint", &redact::url(&self.ec2_endpoint))
            .field("sts_endpoint", &redact::url(&self.sts_endpoint))
            .field("region", &self.region)
            .field("role_arn", &self.role_arn)
            .field("access_key", &self.access_key)
            .field("service", &self.service)
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

/// AWS access settings with cached credentials.
pub struct Config {
    pub(super) client: Client,
    region: String,
    pub(super) role_arn: String,
    /// IRSA may assume a different role; set via `AWS_ROLE_ARN` only.
    pub(super) irsa_role_arn: String,
    pub(super) web_token_path: String,
    pub(super) container_token_path: String,
    ec2_endpoint: String,
    pub(super) sts_endpoint: String,
    service: String,
    pub(super) default_access_key: String,
    pub(super) default_secret_key: String,
    pub(super) profile: String,
    creds: Mutex<Option<Arc<Credentials>>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client: Client::default(),
            region: String::new(),
            role_arn: String::new(),
            irsa_role_arn: String::new(),
            web_token_path: String::new(),
            container_token_path: String::new(),
            ec2_endpoint: String::new(),
            sts_endpoint: String::new(),
            service: String::new(),
            default_access_key: String::new(),
            default_secret_key: String::new(),
            profile: String::new(),
            creds: Mutex::new(None),
        }
    }
}

fn build_api_endpoint(custom: &str, region: &str, service: &str) -> String {
    if custom.is_empty() {
        return format!("https://{service}.{region}.amazonaws.com/");
    }
    let mut endpoint = if custom.contains("://") { custom.to_owned() } else { format!("https://{custom}") };
    if !endpoint.ends_with('/') {
        endpoint.push('/');
    }
    endpoint
}

/// Reads the body of a successful response. The body of a failed one stays out of the error.
fn read_response_body(response: Response, api_url: &str) -> Result<Vec<u8>> {
    let status = response.status;
    let api_url = redact::url(api_url);
    let data = response.bytes().with_context(|| format!("cannot read response from {api_url:?}"))?;
    if status != 200 {
        let (len, code) = (data.len(), error_code(&data));
        bail!("unexpected status code for {api_url:?}; got {status}; want 200; response body: {len} bytes{code}");
    }
    Ok(data)
}

/// `, error code: X` for the code of an AWS error response, if it is a plain identifier.
fn error_code(body: &[u8]) -> String {
    let Ok(root) = xml::parse(body) else { return String::new() };
    // The EC2 API nests its errors once more than STS does.
    let code = [&["Errors", "Error", "Code"][..], &["Error", "Code"]]
        .iter()
        .map(|path| root.text_at(path))
        .find(|c| !c.is_empty())
        .unwrap_or("");
    let plain = code.len() <= 64 && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if code.is_empty() || !plain { String::new() } else { format!(", error code: {code}") }
}

/// Sends `request`. The transport may name the URL in its errors, so it is redacted there.
fn send(client: &Client, request: Request, api_url: &str) -> Result<Response> {
    let shown = redact::url(api_url);
    let (full, named) = (request.url.to_string(), request.url.redacted());
    client.send(request).map_err(|e| {
        let text = format!("{e:#}").replace(&full, &shown).replace(&named, &shown).replace(api_url, &shown);
        anyhow!("cannot perform http request to {shown:?}: {text}")
    })
}

/// A request of the instance metadata service with an IMDSv2 session token.
fn get_metadata_by_path(client: &Client, path: &str) -> Result<Vec<u8>> {
    let token_url = "http://169.254.169.254/latest/api/token";
    let mut request = Request::new("PUT", token_url)?;
    request.headers.set("X-aws-ec2-metadata-token-ttl-seconds", "60");
    let response =
        client.send(request).with_context(|| format!("cannot obtain IMDSv2 session token from {token_url:?}"))?;
    let token = read_response_body(response, token_url)
        .with_context(|| format!("cannot read IMDSv2 session token from {token_url:?}"))?;

    let api_url = format!("http://169.254.169.254/latest/{path}");
    let mut request = Request::get(&api_url)?;
    request.headers.set("X-aws-ec2-metadata-token", &String::from_utf8_lossy(&token));
    let response = client.send(request).with_context(|| format!("cannot obtain response for {api_url:?}"))?;
    read_response_body(response, &api_url)
}

/// The value of `name`, matching the key case-insensitively like Go's `encoding/json`.
fn json_string(object: &serde_json::Value, name: &str) -> String {
    object
        .as_object()
        .and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)))
        .and_then(|(_, v)| v.as_str())
        .unwrap_or("")
        .to_owned()
}

fn parse_expiration(s: &str) -> Result<Option<i64>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    timeutil::parse_time_msec(s).map(Some).with_context(|| format!("cannot parse expiration of {} bytes", s.len()))
}

fn parse_metadata_security_credentials(data: &[u8]) -> Result<Credentials> {
    let parse = || -> Result<Credentials> {
        let json: serde_json::Value = serde_json::from_slice(data)?;
        if !json.is_object() {
            bail!("expecting a JSON object");
        }
        Ok(Credentials {
            access_key_id: json_string(&json, "AccessKeyId"),
            secret_access_key: json_string(&json, "SecretAccessKey"),
            token: json_string(&json, "Token"),
            expiration: parse_expiration(&json_string(&json, "Expiration"))?,
        })
    };
    // The response holds the credentials, so only its size is reported.
    parse().with_context(|| format!("cannot parse metadata security credentials from {} bytes of data", data.len()))
}

/// Parses the response of the `AssumeRole` or `AssumeRoleWithWebIdentity` action `role`.
fn parse_arn_credentials(data: &[u8], role: &str) -> Result<Credentials> {
    // The response holds the credentials, so only its size is reported. The XML errors may quote
    // pieces of it too.
    let context = || format!("cannot parse AssumeRoleResponse response from {} bytes of data", data.len());
    let root = xml::parse(data).map_err(|_| anyhow!("XML syntax error")).with_context(context)?;
    let result = match role {
        "AssumeRole" => "AssumeRoleResult",
        "AssumeRoleWithWebIdentity" => "AssumeRoleWithWebIdentityResult",
        _ => panicf!("BUG: unexpected role: {role:?}"),
    };
    let creds = root.find(&[result, "Credentials"]);
    let text = |name: &str| creds.map_or("", |c| c.text_at(&[name])).to_owned();
    Ok(Credentials {
        access_key_id: text("AccessKeyId"),
        secret_access_key: text("SecretAccessKey"),
        token: text("SessionToken"),
        expiration: parse_expiration(&text("Expiration")).with_context(context)?,
    })
}

fn get_default_region(client: &Client) -> Result<String> {
    let region = getenv("AWS_REGION");
    if !region.is_empty() {
        return Ok(region);
    }
    let data = get_metadata_by_path(client, "dynamic/instance-identity/document")?;
    let json: serde_json::Value = serde_json::from_slice(&data).context("cannot parse identity document")?;
    Ok(json_string(&json, "region"))
}

fn get_instance_role_credentials(client: &Client) -> Result<Credentials> {
    let role =
        get_metadata_by_path(client, "meta-data/iam/security-credentials/").context("cannot get instanceRoleName")?;
    let role = String::from_utf8_lossy(&role);
    let data = get_metadata_by_path(client, &format!("meta-data/iam/security-credentials/{role}"))
        .with_context(|| format!("cannot get security credentials for instanceRoleName {role:?}"))?;
    parse_metadata_security_credentials(&data)
}

/// Credentials of a container from the metadata service.
fn get_credentials_by_path(client: &Client, uri: &str, token: &str) -> Result<Credentials> {
    let mut request = Request::get(uri)?;
    if !token.is_empty() {
        request.headers.add("Authorization", token);
    }
    let response =
        send(client, request, uri).with_context(|| format!("cannot get credentials from {}", redact::url(uri)))?;
    parse_metadata_security_credentials(&read_response_body(response, uri)?)
}

impl Config {
    pub fn new(options: ConfigOptions) -> Result<Config> {
        let mut config = Config {
            role_arn: options.role_arn,
            irsa_role_arn: getenv("AWS_ROLE_ARN"),
            container_token_path: getenv("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE"),
            service: if options.service.is_empty() { "aps".to_owned() } else { options.service },
            default_access_key: getenv("AWS_ACCESS_KEY_ID"),
            default_secret_key: getenv("AWS_SECRET_ACCESS_KEY"),
            profile: options.profile,
            region: options.region,
            web_token_path: getenv("AWS_WEB_IDENTITY_TOKEN_FILE"),
            ..Config::default()
        };
        if config.region.is_empty() {
            config.region = get_default_region(&config.client).context("cannot determine default AWS region")?;
        }
        config.ec2_endpoint = build_api_endpoint(&options.ec2_endpoint, &config.region, "ec2");
        config.sts_endpoint = build_api_endpoint(&options.sts_endpoint, &config.region, "sts");
        if !config.web_token_path.is_empty() && config.irsa_role_arn.is_empty() {
            bail!(
                "roleARN is missing for AWS_WEB_IDENTITY_TOKEN_FILE={:?}; set it via env var AWS_ROLE_ARN",
                config.web_token_path
            );
        }
        // Explicitly set credentials have priority over the environment ones.
        if !options.access_key.is_empty() {
            config.default_access_key = options.access_key;
        }
        if !options.secret_key.is_empty() {
            config.default_secret_key = options.secret_key;
        }
        Ok(config)
    }

    pub fn region(&self) -> &str {
        &self.region
    }

    /// Calls the EC2 API `action`. `filters_query_string` comes from
    /// [`get_filters_query_string`] and may be empty.
    pub fn get_ec2_api_response(
        &self,
        action: &str,
        filters_query_string: &str,
        next_page_token: &str,
    ) -> Result<Vec<u8>> {
        let creds = self.fresh_credentials()?;
        let mut api_url = format!("{}?Action={}", self.ec2_endpoint, query_escape(action));
        if !filters_query_string.is_empty() {
            api_url.push('&');
            api_url.push_str(filters_query_string);
        }
        if !next_page_token.is_empty() {
            api_url.push_str("&NextToken=");
            api_url.push_str(&query_escape(next_page_token));
        }
        api_url.push_str("&Version=2016-11-15");
        let request = new_signed_get_request_with_time(&api_url, "ec2", &self.region, &creds, clock::now_secs())
            .context("cannot create signed request")?;
        let response = send(&self.client, request, &api_url)?;
        read_response_body(response, &api_url)
    }

    /// Signs `request` for the configured service, given the hex SHA-256 of its body.
    pub fn sign_request(&self, request: &mut Request, payload_hash: &str) -> Result<()> {
        let creds = self.fresh_credentials()?;
        sign_request_with_time(request, &self.service, &self.region, payload_hash, &creds, clock::now_secs());
        Ok(())
    }

    pub(super) fn fresh_credentials(&self) -> Result<Arc<Credentials>> {
        let mut cached = self.creds.lock();
        // Static keys without a role never need refreshing.
        let is_static =
            !self.default_access_key.is_empty() && !self.default_secret_key.is_empty() && self.role_arn.is_empty();
        if let Some(creds) = cached.as_ref()
            && (is_static || creds.expiration.is_none_or(|e| e - clock::now_millis() > EXPIRY_DELTA_MILLIS))
        {
            return Ok(Arc::clone(creds));
        }
        let creds = if is_static {
            Credentials {
                access_key_id: self.default_access_key.clone(),
                secret_access_key: self.default_secret_key.clone(),
                ..Credentials::default()
            }
        } else {
            self.get_api_credentials().context("cannot obtain new EC2 API credentials")?
        };
        let creds = Arc::new(creds);
        *cached = Some(Arc::clone(&creds));
        Ok(creds)
    }

    /// New credentials from the static keys, the web identity token, the container or
    /// instance metadata or a profile, then from the role if there is one.
    pub(super) fn get_api_credentials(&self) -> Result<Credentials> {
        let mut creds = Credentials {
            access_key_id: self.default_access_key.clone(),
            secret_access_key: self.default_secret_key.clone(),
            ..Credentials::default()
        };
        let mut full_uri = getenv("AWS_CONTAINER_CREDENTIALS_FULL_URI");
        let relative_uri = getenv("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI");
        if !relative_uri.is_empty() {
            full_uri = format!("http://169.254.170.2{relative_uri}");
        }
        // The profile may supply the role.
        let mut role_arn = self.role_arn.clone();
        if !creds.access_key_id.is_empty() && !creds.secret_access_key.is_empty() {
        } else if !self.web_token_path.is_empty() {
            let token = std::fs::read(&self.web_token_path)
                .with_context(|| format!("cannot read webToken from path: {:?}", self.web_token_path))?;
            return self.web_identity_credentials(&String::from_utf8_lossy(&token), &self.irsa_role_arn);
        } else if !full_uri.is_empty() {
            let mut token = getenv("AWS_CONTAINER_AUTHORIZATION_TOKEN");
            if token.is_empty() && !self.container_token_path.is_empty() {
                let data = std::fs::read(&self.container_token_path).with_context(|| {
                    format!("cannot read containerToken from path: {:?}", self.container_token_path)
                })?;
                token = String::from_utf8_lossy(&data).into_owned();
            }
            creds = get_credentials_by_path(&self.client, &full_uri, &token)?;
        } else if !self.profile.is_empty() {
            let profile = &self.profile;
            let (source_profile, profile_role_arn) = read_aws_config_file(profile)
                .with_context(|| format!("cannot read config file for profile {profile:?}"))?;
            let mut creds_profile = profile;
            if !source_profile.is_empty() {
                if source_profile == *profile {
                    bail!("source_profile for {profile:?} points to itself");
                }
                creds_profile = &source_profile;
            }
            if role_arn.is_empty() {
                role_arn = profile_role_arn;
            }
            creds = read_shared_credentials(creds_profile)
                .with_context(|| format!("cannot read shared credentials for profile {creds_profile:?}"))?
                .ok_or_else(|| anyhow!("missing credentials for profile {creds_profile:?}"))?;
        } else {
            creds = get_instance_role_credentials(&self.client).context("cannot obtain instance role credentials")?;
        }
        if !role_arn.is_empty() {
            creds = self
                .role_arn_credentials(&creds, &role_arn)
                .with_context(|| format!("cannot get credentials for role_arn {role_arn:?}"))?;
        }
        if creds.access_key_id.is_empty() {
            bail!("missing AWS access_key; it may be set via env var AWS_ACCESS_KEY_ID or use instance iam role");
        }
        if creds.secret_access_key.is_empty() {
            bail!("missing AWS secret_key; it may be set via env var AWS_SECRET_ACCESS_KEY or use instance iam role");
        }
        Ok(creds)
    }

    fn sts_url(&self, action: &str, role_arn: &str) -> String {
        // The session name appears in the CloudTrail audit.
        format!(
            "{}?Action={action}&Version=2011-06-15&RoleArn={role_arn}&RoleSessionName=vmagent-ec2-discovery",
            self.sts_endpoint
        )
    }

    fn sts_response(&self, request: Request, api_url: &str) -> Result<Vec<u8>> {
        let response = send(&self.client, request, api_url)?;
        read_response_body(response, api_url)
    }

    /// `AssumeRoleWithWebIdentity`, as used by IRSA in Kubernetes.
    fn web_identity_credentials(&self, token: &str, role_arn: &str) -> Result<Credentials> {
        let api_url = self.sts_url("AssumeRoleWithWebIdentity", role_arn);
        let full_url = format!("{api_url}&WebIdentityToken={}", query_escape(token));
        let request = Request::get(&full_url).context("cannot create signed request")?;
        let data = self.sts_response(request, &api_url)?;
        let creds = parse_arn_credentials(&data, "AssumeRoleWithWebIdentity")?;
        if self.role_arn.is_empty() {
            return Ok(creds);
        }
        // A different role is assumed with these.
        let mut chained = self
            .role_arn_credentials(&creds, &self.role_arn)
            .with_context(|| format!("cannot assume chained role={:?} for roleARN={role_arn:?}", self.role_arn))?;
        if chained.expiration > creds.expiration {
            chained.expiration = creds.expiration;
        }
        Ok(chained)
    }

    fn role_arn_credentials(&self, creds: &Credentials, role_arn: &str) -> Result<Credentials> {
        let api_url = self.sts_url("AssumeRole", role_arn);
        let request = new_signed_get_request_with_time(&api_url, "sts", &self.region, creds, clock::now_secs())
            .context("cannot create signed request")?;
        parse_arn_credentials(&self.sts_response(request, &api_url)?, "AssumeRole")
    }
}

/// An EC2 filter,
/// <https://docs.aws.amazon.com/AWSEC2/latest/APIReference/API_Filter.html>.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub name: String,
    pub values: Vec<String>,
}

impl Filter {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut filter = Self::default();
        yaml::fill(v, "awsapi.Filter", |key, v| {
            match key {
                "name" => filter.name = yaml::string(v, key)?,
                "values" => filter.values = yaml::string_list(v, key)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(filter)
    }
}

/// The query string of `filters`.
pub fn get_filters_query_string(filters: &[Filter]) -> String {
    let mut args = Vec::new();
    for (i, f) in filters.iter().enumerate() {
        let i = i + 1;
        args.push(format!("Filter.{i}.Name={}", query_escape(&f.name)));
        for (j, v) in f.values.iter().enumerate() {
            args.push(format!("Filter.{i}.Value.{}={}", j + 1, query_escape(v)));
        }
    }
    args.join("&")
}

#[cfg(test)]
mod tests;
