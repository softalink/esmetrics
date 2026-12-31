//! `lib/promscrape/discovery/openstack`.
mod auth;
mod hypervisor;
mod instance;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::client::Request;
use esm_http::promauth::{Options, Secret, TlsConfig, yaml};
use esm_http::url::Url;
use esm_protocol::promutil::Labels;
use esm_runtime::{flag, infof};
use parking_lot::Mutex;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use self::auth::{build_auth_request_body, get_compute_endpoint_url, parse_auth_response};
use super::common::{error_code, finish, int, opt_bool, opt_secret, opt_string, put_num, put_str, register};
use super::lazy::Lazy;
use super::raw::RawClient;
use crate::discoveryutil::ConfigKey;
use crate::redact::redact_url;
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.openstackSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in openstack API server. This works only if openstack_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#openstack_sd_configs for details");

/// Go sets no timeout; a bound keeps a silent server from blocking the discovery for good.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#openstack_sd_config>
#[derive(Clone, Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    identity_endpoint: String,
    username: String,
    userid: String,
    password: Option<Secret>,
    project_name: String,
    project_id: String,
    domain_name: String,
    domain_id: String,
    application_credential_name: String,
    application_credential_id: String,
    application_credential_secret: Option<Secret>,
    role: String,
    region: String,
    port: i64,
    all_tenants: bool,
    tls_config: Option<TlsConfig>,
    availability: String,
}

#[derive(Clone)]
struct Credentials {
    compute_url: Url,
    token: String,
    expiration_msec: i64,
}

struct ApiConfig {
    client: RawClient,
    port: i64,
    credentials: Mutex<Option<Arc<Credentials>>>,
    auth_token_request: Vec<u8>,
    endpoint: String,
    all_tenants: bool,
    region: String,
    availability: String,
}

fn now_msec() -> i64 {
    esm_runtime::clock::now_nanos() / 1_000_000
}

/// Appends `segments` to the path of `url`, like `path.Join`.
fn join_path(url: &str, segments: &[&str]) -> Result<Url> {
    let mut u = Url::parse(url).map_err(|_| anyhow!("cannot parse url {:?}", redact_url(url)))?;
    let path = u.escaped_path();
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    parts.extend(segments);
    u.set_path(&format!("/{}", parts.join("/")))?;
    Ok(u)
}

impl ApiConfig {
    fn credentials(&self) -> Result<Arc<Credentials>> {
        let mut cached = self.credentials.lock();
        if let Some(c) = cached.as_ref().filter(|c| c.expiration_msec - now_msec() > 10_000) {
            return Ok(Arc::clone(c));
        }
        let fresh = self.new_credentials().map_err(|e| anyhow!("cannot refresh OpenStack api token: {e:#}"))?;
        infof!(
            "successfully refreshed OpenStack api token; expiration: {:.3} seconds",
            (fresh.expiration_msec - now_msec()) as f64 / 1e3
        );
        let fresh = Arc::new(fresh);
        *cached = Some(Arc::clone(&fresh));
        Ok(fresh)
    }

    fn new_credentials(&self) -> Result<Credentials> {
        let url = join_path(&self.endpoint, &["auth", "tokens"])?;
        let shown = redact_url(&url.to_string()).into_owned();
        let mut req = Request::from_url("POST", url).with_body(self.auth_token_request.clone());
        req.headers.set("Content-Type", "application/json");
        let resp =
            self.client.send(req).map_err(|e| anyhow!("failed query openstack identity api at url {shown}: {e:#}"))?;
        if resp.status != 201 {
            bail!("auth failed, bad status code: {}, want: 201", resp.status);
        }
        let token = resp.headers.get("X-Subject-Token").unwrap_or_default().to_owned();
        if token.is_empty() {
            bail!("auth failed, response without X-Subject-Token");
        }
        let parsed = parse_auth_response(&resp.body)?;
        let compute_url = get_compute_endpoint_url(&parsed.token.catalog, &self.availability, &self.region).map_err(
            |e| {
                anyhow!(
                    "cannot get computeEndpoint, account doesn't have enough permissions, availability: {}, region: {}; error: {e:#}",
                    self.availability,
                    self.region
                )
            },
        )?;
        Ok(Credentials { compute_url, token, expiration_msec: parsed.expiration_msec()? })
    }

    fn get_api_response(&self, url: &str) -> Result<Vec<u8>> {
        let token = self.credentials()?.token.clone();
        let shown = redact_url(url);
        let mut req =
            Request::get(url).map_err(|_| anyhow!("cannot create new request for openstack api url {shown}"))?;
        req.headers.set("X-Auth-Token", &token);
        let resp = self.client.send(req).map_err(|e| anyhow!("cannot query openstack api url {shown}: {e:#}"))?;
        if resp.status != 200 {
            bail!(
                "unexpected status code for {shown:?}; got {}; want 200; response body: {} bytes{}",
                resp.status,
                resp.body.len(),
                error_code(&resp.body)
            );
        }
        Ok(resp.body)
    }
}

fn credentials_from_env() -> SdConfig {
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let or = |name: &str, fallback: &str| {
        let v = env(name);
        if v.is_empty() { env(fallback) } else { v }
    };
    SdConfig {
        identity_endpoint: env("OS_AUTH_URL"),
        username: env("OS_USERNAME"),
        userid: env("OS_USERID"),
        password: Some(Secret(env("OS_PASSWORD"))),
        project_name: or("OS_PROJECT_NAME", "OS_TENANT_NAME"),
        project_id: or("OS_PROJECT_ID", "OS_TENANT_ID"),
        domain_name: env("OS_DOMAIN_NAME"),
        domain_id: env("OS_DOMAIN_ID"),
        application_credential_name: env("OS_APPLICATION_CREDENTIAL_NAME"),
        application_credential_id: env("OS_APPLICATION_CREDENTIAL_ID"),
        application_credential_secret: Some(Secret(env("OS_APPLICATION_CREDENTIAL_SECRET"))),
        ..SdConfig::default()
    }
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "openstack.SDConfig", |key, v| {
            let string = match key {
                "identity_endpoint" => &mut c.identity_endpoint,
                "username" => &mut c.username,
                "userid" => &mut c.userid,
                "project_name" => &mut c.project_name,
                "project_id" => &mut c.project_id,
                "domain_name" => &mut c.domain_name,
                "domain_id" => &mut c.domain_id,
                "application_credential_name" => &mut c.application_credential_name,
                "application_credential_id" => &mut c.application_credential_id,
                "role" => &mut c.role,
                "region" => &mut c.region,
                "availability" => &mut c.availability,
                _ => {
                    match key {
                        "password" => c.password = opt_secret(v, key)?,
                        "application_credential_secret" => c.application_credential_secret = opt_secret(v, key)?,
                        "port" => c.port = int(v, key)?,
                        "all_tenants" => c.all_tenants = opt_bool(v, key)?.unwrap_or_default(),
                        "tls_config" => {
                            c.tls_config = if v.is_null() { None } else { Some(TlsConfig::from_yaml(v)?) };
                        }
                        _ => return Ok(false),
                    }
                    return Ok(true);
                }
            };
            *string = opt_string(v, key)?.unwrap_or_default();
            Ok(true)
        })?;
        Ok(c)
    }
}

impl Lazy for SdConfig {
    type Api = ApiConfig;

    fn key(&self) -> &ConfigKey {
        &self.key
    }

    fn new_api(&self, base_dir: &str) -> Result<ApiConfig> {
        let auth = match &self.tls_config {
            Some(tls) => {
                let opts =
                    Options { base_dir: base_dir.to_owned(), tls_config: Some(tls.clone()), ..Options::default() };
                Some(opts.new_config().map_err(|e| anyhow!("cannot parse TLS config: {e:#}"))?)
            }
            None => None,
        };
        let mut sdc_auth = if self.identity_endpoint.is_empty() { credentials_from_env() } else { self.clone() };
        if sdc_auth.identity_endpoint.ends_with("v2.0") {
            bail!("identity_endpoint v2.0 is not supported");
        }
        if let Some(endpoint) = sdc_auth.identity_endpoint.strip_suffix(".0") {
            sdc_auth.identity_endpoint = endpoint.to_owned();
        }
        let endpoint = sdc_auth.identity_endpoint.clone();
        Url::parse(&endpoint)
            .map_err(|_| anyhow!("cannot parse identity_endpoint {} as url", redact_url(&endpoint)))?;
        Ok(ApiConfig {
            client: RawClient::new("vm_promscrape_discovery_openstack", auth.as_ref(), None, TIMEOUT),
            port: if self.port == 0 { 80 } else { self.port },
            credentials: Mutex::new(None),
            auth_token_request: build_auth_request_body(&sdc_auth)?,
            endpoint,
            all_tenants: self.all_tenants,
            region: self.region.clone(),
            availability: if self.availability.is_empty() { "public".into() } else { self.availability.clone() },
        })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        match self.role.as_str() {
            "hypervisor" => {
                let hvs = hypervisor::get_hypervisors(api).map_err(|e| anyhow!("cannot get hypervisors: {e:#}"))?;
                Ok(hypervisor::add_hypervisor_labels(&hvs, api.port))
            }
            "instance" => Ok(instance::add_instance_labels(&instance::get_servers(api)?, api.port)),
            role => bail!("skipping unexpected role={role:?}; must be one of `instance` or `hypervisor`"),
        }
    }

    fn stop(api: &ApiConfig) {
        api.client.stop();
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "identity_endpoint", &self.identity_endpoint);
        put_str(&mut h, "username", &self.username);
        put_str(&mut h, "userid", &self.userid);
        if let Some(p) = &self.password {
            put(&mut h, "password", text(p.0.as_str()));
        }
        put_str(&mut h, "project_name", &self.project_name);
        put_str(&mut h, "project_id", &self.project_id);
        put_str(&mut h, "domain_name", &self.domain_name);
        put_str(&mut h, "domain_id", &self.domain_id);
        put_str(&mut h, "application_credential_name", &self.application_credential_name);
        put_str(&mut h, "application_credential_id", &self.application_credential_id);
        if let Some(s) = &self.application_credential_secret {
            put(&mut h, "application_credential_secret", text(s.0.as_str()));
        }
        put(&mut h, "role", text(self.role.as_str()));
        put(&mut h, "region", text(self.region.as_str()));
        put_num(&mut h, "port", self.port);
        if self.all_tenants {
            put(&mut h, "all_tenants", plain(true));
        }
        if let Some(tls) = &self.tls_config {
            let mut m = Hash::new();
            tls.to_yaml(&mut m);
            put(&mut h, "tls_config", Yaml::Hash(m));
        }
        put_str(&mut h, "availability", &self.availability);
        // `finish` masks the secrets.
        finish(h)
    }
}

register!("openstack_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::SdConfig as _;
    use crate::discovery::testutil::{Reply, Server, ok, status};

    #[test]
    fn discovers_with_a_token_and_hides_secrets() {
        let srv = Server::new(|req| {
            let url = format!("http://{}", req.header("host"));
            match req.path.split('?').next().unwrap_or("") {
                "/v3/auth/tokens" => Reply::Full(
                    201,
                    vec![("X-Subject-Token".into(), "tkn".into())],
                    format!(
                        r#"{{"token":{{"expires_at":"2099-01-01T00:00:00Z","catalog":[{{"type":"compute","endpoints":[{{"interface":"public","url":"{url}/compute"}}]}}]}}}}"#
                    ),
                ),
                "/compute/os-hypervisors/detail" if req.header("x-auth-token") == "tkn" => {
                    ok(r#"{"hypervisors":[{"host_ip":"10.0.0.1","id":1}]}"#)
                }
                _ => status(401, "denied"),
            }
        });
        let v = esm_http::promauth::yaml::parse(&format!(
            "identity_endpoint: '{}/v3'\nusername: u\npassword: SEKRET1\ndomain_name: d\nrole: hypervisor\n",
            srv.url
        ))
        .unwrap();
        let mut sdc = SdConfig::from_yaml(&v).unwrap();
        assert_eq!(sdc.get_labels(".").unwrap().len(), 1);
        sdc.must_stop();
        sdc.role = "instance".into();
        let err = format!("{:#}", sdc.get_labels(".").unwrap_err());
        sdc.must_stop();
        for s in [err, crate::yamlconv::emit(&sdc.to_yaml())] {
            assert!(!s.contains("SEKRET") && !s.contains("tkn"), "{s}");
        }
    }
}
