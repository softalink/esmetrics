//! The cloud environments and the auth tokens of the Azure APIs.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::client::Request;
use esm_http::url::{Url, Values};
use esm_runtime::{clock, errorf};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;

use super::SdConfig;
use crate::discovery::common::from_json;
use crate::discoveryutil::Client;
use crate::redact::redact_url;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct CloudEnvironment {
    pub active_directory_endpoint: String,
    pub resource_manager_endpoint: String,
}

const CLOUD_ENVIRONMENTS: [(&str, &str, &str); 6] = [
    ("AZURECHINACLOUD", "https://login.chinacloudapi.cn", "https://management.chinacloudapi.cn"),
    ("AZUREGERMANCLOUD", "https://login.microsoftonline.de", "https://management.microsoftazure.de"),
    ("AZURECLOUD", "https://login.microsoftonline.com", "https://management.azure.com"),
    ("AZUREPUBLICCLOUD", "https://login.microsoftonline.com", "https://management.azure.com"),
    ("AZUREUSGOVERNMENT", "https://login.microsoftonline.us", "https://management.usgovcloudapi.net"),
    ("AZUREUSGOVERNMENTCLOUD", "https://login.microsoftonline.us", "https://management.usgovcloudapi.net"),
];

pub(super) type GetEnv<'a> = &'a dyn Fn(&str) -> String;

pub(super) fn cloud_env_by_name(name: &str, getenv: GetEnv) -> Result<CloudEnvironment> {
    let name = name.to_uppercase();
    if name == "AZURESTACKCLOUD" {
        let path = getenv("AZURE_ENVIRONMENT_FILEPATH");
        let data = std::fs::read(&path).with_context(|| format!("cannot file {path:?}"))?;
        return from_json(&data)
            .map_err(|e| anyhow!("cannot parse cloud environment endpoints from file {path:?}: {e}"));
    }
    let found = CLOUD_ENVIRONMENTS.iter().find(|(n, ..)| *n == name);
    let Some((_, directory, manager)) = found else {
        let supported: Vec<&str> = CLOUD_ENVIRONMENTS.iter().map(|(n, ..)| *n).collect();
        bail!("unsupported `environment: {name:?}`; supported values: {}", supported.join(","));
    };
    Ok(CloudEnvironment {
        active_directory_endpoint: (*directory).to_owned(),
        resource_manager_endpoint: (*manager).to_owned(),
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct TokenResponse {
    pub access_token: String,
    /// A number or a string with one.
    pub expires_in: Value,
    pub expires_on: String,
}

/// The lifetime of the token in seconds.
pub(super) fn parse_token_expiry(tr: &TokenResponse) -> Result<i64> {
    let text = match &tr.expires_in {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    if text.is_empty() {
        let on: i64 = tr
            .expires_on
            .parse()
            .map_err(|_| anyhow!("cannot parse expiresOn of {} bytes in auth token response", tr.expires_on.len()))?;
        return Ok(on - (clock::now_nanos() / 1_000_000_000));
    }
    text.parse().map_err(|_| anyhow!("cannot parse expiresIn of {} bytes auth token response", text.len()))
}

pub(super) type RefreshToken = Box<dyn Fn() -> Result<(String, Duration)> + Send + Sync>;

/// How the token is requested.
struct TokenRequest {
    endpoint: String,
    path: String,
    modify: Box<dyn Fn(&mut Request) + Send + Sync>,
}

fn post(req: &mut Request, body: &str) {
    req.method = "POST".to_owned();
    req.body = Some(body.as_bytes().into());
}

fn oauth_request(sdc: &SdConfig, env: &CloudEnvironment) -> Result<TokenRequest> {
    if sdc.tenant_id.is_empty() {
        bail!("missing `tenant_id` config option for `authentication_method: Oauth`");
    }
    if sdc.client_id.is_empty() {
        bail!("missing `client_id` config option for `authentication_method: OAuth`");
    }
    let secret = sdc.client_secret.as_ref().map_or("", |s| &s.0);
    if secret.is_empty() {
        bail!("missing `client_secret` config option for `authentication_method: OAuth`");
    }
    let mut q = Values::default();
    q.set("grant_type", "client_credentials");
    q.set("client_id", &sdc.client_id);
    q.set("client_secret", secret);
    q.set("resource", &env.resource_manager_endpoint);
    let params = q.encode();
    Ok(TokenRequest {
        endpoint: env.active_directory_endpoint.clone(),
        path: format!("/{}/oauth2/token", sdc.tenant_id),
        modify: Box::new(move |req| post(req, &params)),
    })
}

fn managed_identity_request(sdc: &SdConfig, env: &CloudEnvironment, getenv: GetEnv) -> Result<TokenRequest> {
    let mut endpoint = getenv("MSI_ENDPOINT");
    if endpoint.is_empty() {
        endpoint = "http://169.254.169.254/metadata/identity/oauth2/token".to_owned();
    }
    let mut url =
        Url::parse(&endpoint).map_err(|_| anyhow!("cannot parse MSI endpoint url {:?}", redact_url(&endpoint)))?;
    let msi_secret = getenv("MSI_SECRET");
    let identity_header = getenv("IDENTITY_HEADER");
    let (mut client_id_param, mut api_version) = ("client_id", "2018-02-01");
    if !msi_secret.is_empty() {
        (client_id_param, api_version) = ("clientid", "2017-09-01");
    }
    if !identity_header.is_empty() {
        (client_id_param, api_version) = ("client_id", "2019-08-01");
    }
    let mut q = url.query();
    q.set("api-version", api_version);
    q.set(client_id_param, &sdc.client_id);
    q.set("resource", &env.resource_manager_endpoint);
    url.raw_query = q.encode();
    Ok(TokenRequest {
        endpoint: format!("{}://{}", url.scheme, url.host),
        path: url.request_uri(),
        modify: Box::new(move |req| {
            if msi_secret.is_empty() {
                req.headers.set("Metadata", "true");
                return;
            }
            req.headers.set("secret", &msi_secret);
            if !identity_header.is_empty() {
                req.headers.set("X-IDENTITY-HEADER", &msi_secret);
            }
        }),
    })
}

fn workload_identity_request(env: &CloudEnvironment, getenv: GetEnv) -> Result<TokenRequest> {
    let tenant_id = getenv("AZURE_TENANT_ID");
    let client_id = getenv("AZURE_CLIENT_ID");
    let token_file = getenv("AZURE_FEDERATED_TOKEN_FILE");
    if tenant_id.is_empty() || client_id.is_empty() || token_file.is_empty() {
        bail!(
            "missing AZURE_TENANT_ID, AZURE_CLIENT_ID or AZURE_FEDERATED_TOKEN_FILE env var for `authentication_method: WorkloadIdentity`"
        );
    }
    let scope = format!("{}/.default", env.resource_manager_endpoint);
    Ok(TokenRequest {
        endpoint: env.active_directory_endpoint.clone(),
        path: format!("/{tenant_id}/oauth2/v2.0/token"),
        // The file is read on every refresh, since Kubernetes rotates it.
        modify: Box::new(move |req| {
            let assertion = std::fs::read_to_string(&token_file).unwrap_or_else(|e| {
                errorf!("azure_sd_configs: cannot read federated token from AZURE_FEDERATED_TOKEN_FILE: {}", e);
                String::new()
            });
            let mut q = Values::default();
            q.set("grant_type", "client_credentials");
            q.set("client_id", &client_id);
            q.set("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer");
            q.set("client_assertion", &assertion);
            q.set("scope", &scope);
            post(req, &q.encode());
            req.headers.set("Content-Type", "application/x-www-form-urlencoded");
        }),
    })
}

/// The function which fetches a token, with the client it uses.
pub(super) fn get_refresh_token_func(
    sdc: &SdConfig,
    base_dir: &str,
    env: &CloudEnvironment,
    getenv: GetEnv,
) -> Result<(RefreshToken, Arc<Client>)> {
    let method = if sdc.authentication_method.is_empty() { "OAuth" } else { &sdc.authentication_method };
    let request = match method.to_lowercase().as_str() {
        "oauth" => oauth_request(sdc, env)?,
        "managedidentity" => managed_identity_request(sdc, env, getenv)?,
        "workloadidentity" => workload_identity_request(env, getenv)?,
        _ => bail!(
            "unsupported `authentication_method: {method:?}` only `OAuth`, `ManagedIdentity` and `WorkloadIdentity` are supported"
        ),
    };
    let client =
        sdc.settings.new_client(base_dir, &request.endpoint).map_err(|e| anyhow!("cannot build auth client: {e:#}"))?;
    let client = Arc::new(client);
    let auth_client = Arc::clone(&client);
    let refresh: RefreshToken = Box::new(move || {
        let data = auth_client.get_api_response_with_req_params(&request.path, &*request.modify).map_err(|e| {
            // The body of a failed token request isn't shown.
            let text = format!("{e:#}");
            anyhow!("{}", text.split("; response body:").next().unwrap_or_default())
        })?;
        let tr: TokenResponse =
            from_json(&data).map_err(|_| anyhow!("cannot parse token auth response of {} bytes", data.len()))?;
        let seconds = parse_token_expiry(&tr)?;
        Ok((tr.access_token, Duration::from_secs(u64::try_from(seconds).unwrap_or(0))))
    });
    Ok((refresh, client))
}

pub(super) struct ApiConfig {
    pub client: Arc<Client>,
    /// The client of `refresh_token`, to be stopped with the other one.
    pub auth_client: Option<Arc<Client>>,
    pub port: i64,
    pub resource_group: String,
    pub subscription_id: String,
    pub refresh_token: RefreshToken,
    /// The token and its expiration in monotonic nanoseconds.
    pub token: Mutex<(String, i64)>,
    pub api_server_host: String,
}

impl ApiConfig {
    /// The cached token; empty if it cannot be refreshed.
    pub fn auth_token(&self) -> String {
        let mut token = self.token.lock();
        let now = clock::monotonic_nanos();
        if token.1 - now > 30_000_000_000 {
            return token.0.clone();
        }
        match (self.refresh_token)() {
            Ok((fresh, lifetime)) => {
                let lifetime = i64::try_from(lifetime.as_nanos()).unwrap_or(i64::MAX);
                *token = (fresh, now.saturating_add(lifetime));
                token.0.clone()
            }
            Err(e) => {
                errorf!("cannot refresh azure auth token: {:#}", e);
                String::new()
            }
        }
    }

    pub fn stop(&self) {
        self.client.stop();
        if let Some(c) = &self.auth_client {
            c.stop();
        }
    }
}

pub(super) fn new_api_config(sdc: &SdConfig, base_dir: &str) -> Result<ApiConfig> {
    if sdc.subscription_id.is_empty() {
        bail!("missing `subscription_id` config option");
    }
    let getenv = |name: &str| std::env::var(name).unwrap_or_default();
    let environment = if sdc.environment.is_empty() { "AZURECLOUD" } else { &sdc.environment };
    let env = cloud_env_by_name(environment, &getenv)
        .map_err(|e| anyhow!("cannot read configs for `environment: {environment:?}`: {e:#}"))?;
    let (refresh_token, auth_client) = get_refresh_token_func(sdc, base_dir, &env, &getenv)?;
    let client = sdc.settings.new_client(base_dir, &env.resource_manager_endpoint)?;
    let url = Url::parse(client.api_server()).map_err(|_| anyhow!("cannot parse the resource manager endpoint"))?;
    let api_server_host = url.hostname().to_owned();
    Ok(ApiConfig {
        client: Arc::new(client),
        auth_client: Some(auth_client),
        port: if sdc.port == 0 { 80 } else { sdc.port },
        resource_group: sdc.resource_group.clone(),
        subscription_id: sdc.subscription_id.clone(),
        refresh_token,
        token: Mutex::new((String::new(), 0)),
        api_server_host,
    })
}
