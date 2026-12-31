//! The endpoints, the credentials and the paged lists of the Yandex Cloud API.
use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use esm_http::client::Request;
use esm_http::url::{Url, query_escape};
use esm_runtime::{clock, infof};
use parking_lot::Mutex;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::discovery::common::from_json;
use crate::discovery::raw::{RawClient, RawResponse};
use crate::redact::redact_url;

const METADATA_URL: &str = "http://169.254.169.254";

struct Credentials {
    token: String,
    expiration_msec: i64,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("expiration_msec", &self.expiration_msec).finish_non_exhaustive()
    }
}

pub(super) struct ApiConfig {
    pub client: RawClient,
    /// `None` to use the credentials of the instance.
    passport_oauth_token: Option<String>,
    service_endpoints: HashMap<String, String>,
    pub folder_ids: Vec<String>,
    /// The metadata service of the instance; replaced by the tests.
    pub metadata_url: String,
    credentials: Mutex<Option<Arc<Credentials>>>,
}

fn now_msec() -> i64 {
    clock::now_nanos() / 1_000_000
}

fn expiration_msec(rfc3339: &str) -> Result<i64> {
    if rfc3339.is_empty() {
        return Ok(0);
    }
    esm_util::timeutil::parse_time_msec(rfc3339).map_err(|_| anyhow!("invalid expiration time"))
}

/// The body of a `200` response. The bodies of the errors aren't shown.
fn check(resp: RawResponse, url: &str) -> Result<Vec<u8>> {
    if resp.status == 200 {
        return Ok(resp.body);
    }
    let len = resp.body.len();
    bail!("unexpected status code for {:?}; got {}; want 200; response body: {len} bytes", redact_url(url), resp.status)
}

fn parse_secret<T: DeserializeOwned>(data: &[u8], what: &str, url: &str) -> Result<T> {
    from_json(data).map_err(|_| anyhow!("cannot parse {what} from {} of {} bytes", redact_url(url), data.len()))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Endpoints {
    endpoints: Vec<Endpoint>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Endpoint {
    id: String,
    address: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct GceToken {
    access_token: String,
    expires_in: i64,
    token_type: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Ec2Token {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "Expiration")]
    expiration: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct IamToken {
    #[serde(rename = "iamToken")]
    iam_token: String,
    #[serde(rename = "expiresAt")]
    expires_at: String,
}

/// A page of a list.
pub(super) trait Page: DeserializeOwned {
    type Item;
    /// The items and the token of the next page.
    fn into_parts(self) -> (Vec<Self::Item>, String);
}

fn service_endpoints(client: &RawClient, api_endpoint: &str) -> Result<HashMap<String, String>> {
    let shown = redact_url(api_endpoint);
    let url = Url::parse(api_endpoint).map_err(|_| anyhow!("cannot parse api_endpoint {shown:?}"))?;
    if url.scheme.is_empty() {
        bail!("missing scheme in api_endpoint {shown:?}");
    }
    if url.host.is_empty() {
        bail!("missing host in api_endpoint {shown:?}");
    }
    let endpoints_url = format!("{api_endpoint}/endpoints");
    let shown = redact_url(&endpoints_url);
    let req = Request::get(&endpoints_url).map_err(|_| anyhow!("cannot parse {shown:?}"))?;
    let resp = client.send(req).map_err(|e| anyhow!("cannot query {shown:?}: {e:#}"))?;
    let data = check(resp, &endpoints_url)?;
    let endpoints: Endpoints =
        from_json(&data).map_err(|e| anyhow!("cannot parse API endpoints list: {e}; data={} bytes", data.len()))?;
    Ok(endpoints.endpoints.into_iter().map(|e| (e.id, format!("{}://{}", url.scheme, e.address))).collect())
}

impl ApiConfig {
    pub fn new(
        client: RawClient,
        api_endpoint: &str,
        passport_oauth_token: Option<String>,
        folder_ids: Vec<String>,
    ) -> Result<ApiConfig> {
        let service_endpoints = service_endpoints(&client, api_endpoint)
            .map_err(|e| anyhow!("cannot obtain endpoints for yandex services: {e:#}"))?;
        if passport_oauth_token.is_some() {
            infof!("yandexcloud_sd: using yandex passport OAuth token");
        }
        Ok(ApiConfig {
            client,
            passport_oauth_token,
            service_endpoints,
            folder_ids,
            metadata_url: METADATA_URL.to_owned(),
            credentials: Mutex::new(None),
        })
    }

    pub fn endpoint(&self, service: &str) -> &str {
        self.service_endpoints.get(service).map_or("", String::as_str)
    }

    fn credentials(&self) -> Result<Arc<Credentials>> {
        let mut cached = self.credentials.lock();
        if let Some(c) = cached.as_ref().filter(|c| c.expiration_msec - now_msec() > 10_000) {
            return Ok(Arc::clone(c));
        }
        let fresh = match &self.passport_oauth_token {
            Some(token) => self.iam_token(token).map_err(|e| anyhow!("cannot get IAM token: {e:#}")),
            // The GCE compatible metadata service first, then the EC2 one.
            None => self.gce_credentials().or_else(|gce| self.ec2_credentials().map_err(|_| gce)),
        }
        .map_err(|e| anyhow!("cannot refresh service account api token: {e:#}"))?;
        infof!(
            "yandexcloud_sd: successfully refreshed service account api token; expiration: {:.3} seconds",
            (fresh.expiration_msec - now_msec()) as f64 / 1e3
        );
        let fresh = Arc::new(fresh);
        *cached = Some(Arc::clone(&fresh));
        Ok(fresh)
    }

    fn gce_credentials(&self) -> Result<Credentials> {
        let url = format!("{}/computeMetadata/v1/instance/service-accounts/default/token", self.metadata_url);
        let mut req = Request::get(&url)?;
        req.headers.set("Metadata-Flavor", "Google");
        let resp = self.client.send(req).map_err(|e| anyhow!("cannot obtain GCE token from {url}: {e:#}"))?;
        let data = check(resp, &url).map_err(|e| anyhow!("cannot read GCE token from {url}: {e:#}"))?;
        let token: GceToken = parse_secret(&data, "GCE token", &url)?;
        if token.token_type != "Bearer" {
            bail!("unsupported GCE token type received from {url}; supported: \"Bearer\"");
        }
        let expiration_msec = now_msec().saturating_add(token.expires_in.saturating_mul(1000));
        Ok(Credentials { token: token.access_token, expiration_msec })
    }

    fn ec2_credentials(&self) -> Result<Credentials> {
        let url = format!("{}/latest/meta-data/iam/security-credentials/default", self.metadata_url);
        let resp = self
            .client
            .send(Request::get(&url)?)
            .map_err(|e| anyhow!("cannot read Amazon EC2 IMDBSv1 token from {url}: {e:#}"))?;
        let data = check(resp, &url)?;
        let token: Ec2Token = parse_secret(&data, "Amazon EC2 IMDBSv1 token", &url)?;
        Ok(Credentials { token: token.token, expiration_msec: expiration_msec(&token.expiration)? })
    }

    fn iam_token(&self, passport: &str) -> Result<Credentials> {
        let url = format!("{}/iam/v1/tokens", self.endpoint("iam"));
        let shown = redact_url(&url);
        let body = serde_json::json!({"yandexPassportOauthToken": passport}).to_string();
        let mut req =
            Request::new("POST", &url).map_err(|_| anyhow!("cannot parse {shown:?}"))?.with_body(body.into_bytes());
        req.headers.set("Content-Type", "application/json");
        let resp = self
            .client
            .send(req)
            .map_err(|e| anyhow!("cannot send request to yandex cloud iam api {shown:?}: {e:#}"))?;
        let data = check(resp, &url)?;
        let token: IamToken = parse_secret(&data, "iam token", &url)?;
        Ok(Credentials { token: token.iam_token, expiration_msec: expiration_msec(&token.expires_at)? })
    }

    fn get(&self, url: &str) -> Result<Vec<u8>> {
        let token = self.credentials()?.token.clone();
        let shown = redact_url(url);
        let mut req = Request::get(url).map_err(|_| anyhow!("cannot parse {shown:?}"))?;
        req.headers.set("Authorization", &format!("Bearer {token}"));
        let resp = self.client.send(req).map_err(|e| anyhow!("cannot query yandex cloud api url {shown}: {e:#}"))?;
        check(resp, url)
    }

    /// All the items of the list at `url`, following the page tokens.
    pub fn get_all_pages<P: Page>(&self, url: &str, what: &str) -> Result<Vec<P::Item>> {
        let mut all = Vec::new();
        let mut next = url.to_owned();
        loop {
            let data = self.get(&next).map_err(|e| anyhow!("cannot get {what}: {e:#}"))?;
            let page: P = from_json(&data).map_err(|e| {
                anyhow!(
                    "cannot parse {what} response from {:?}: {e}; response body: {} bytes",
                    redact_url(&next),
                    data.len()
                )
            })?;
            let (items, token) = page.into_parts();
            all.extend(items);
            if token.is_empty() {
                return Ok(all);
            }
            let delimiter = if url.contains('?') { '&' } else { '?' };
            next = format!("{url}{delimiter}pageToken={}", query_escape(&token));
        }
    }
}

#[cfg(test)]
mod debug_tests {
    #[test]
    fn debug_output_hides_secrets() {
        let creds = super::Credentials { token: "S3CRET".into(), expiration_msec: 1 };
        let out = format!("{creds:?}");
        assert!(!out.contains("S3CRET"), "{out}");
    }
}
