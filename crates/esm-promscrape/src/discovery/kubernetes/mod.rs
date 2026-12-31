//! `lib/promscrape/discovery/kubernetes`.
mod endpoints;
mod endpointslice;
mod ingress;
mod kubeconfig;
mod namespace;
mod node;
mod pod;
mod service;
#[cfg(test)]
mod testutil;
mod types;
mod url_watcher;
mod watcher;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::netutil::join_host_port;
use esm_http::promauth::{Config as AuthConfig, HttpClientConfig, Options, TlsConfig, yaml};
use esm_http::proxy::ProxyUrl;
use esm_protocol::promutil::Labels;
use esm_runtime::{flag, warnf};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

pub(crate) use self::watcher::stop_all;
use self::watcher::{ApiWatcher, get_group_watcher};
use super::ScrapeWorkFunc;
use super::common::{Runtime, finish, parse_proxy_url, put_list, put_proxy_url, put_str, register, same, secrets_of};
use crate::redact::{hide, redact_url};
use crate::scrapework::ScrapeWork;
use crate::yamlconv::{plain, put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.kubernetesSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in Kubernetes API server. This works only if kubernetes_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#kubernetes_sd_configs for details");
flag!(pub(crate) API_SERVER_TIMEOUT: Duration, "promscrape.kubernetes.apiServerTimeout", Duration::from_secs(30 * 60),
    "How frequently to reload the full state from Kubernetes API server");
flag!(pub(crate) ATTACH_NODE_METADATA_ALL: bool, "promscrape.kubernetes.attachNodeMetadataAll", false,
    "Whether to set attach_metadata.node=true for all the kubernetes_sd_configs at -promscrape.config . It is possible to set attach_metadata.node=false individually per each kubernetes_sd_configs . See https://docs.victoriametrics.com/victoriametrics/sd_configs/#kubernetes_sd_configs");
flag!(pub(crate) ATTACH_NAMESPACE_METADATA_ALL: bool, "promscrape.kubernetes.attachNamespaceMetadataAll", false,
    "Whether to set attach_metadata.namespace=true for all the kubernetes_sd_configs at -promscrape.config . It is possible to set attach_metadata.namespace=false individually per each kubernetes_sd_configs . See https://docs.victoriametrics.com/victoriametrics/sd_configs/#kubernetes_sd_configs");
flag!(pub(crate) USE_HTTP2_CLIENT: bool, "promscrape.kubernetes.useHTTP2Client", false,
    "Whether to use HTTP/2 client for connection to Kubernetes API server. This may reduce amount of concurrent connections to API server when watching for a big number of Kubernetes objects.");

/// Logs the flags which have no effect here.
pub(crate) fn warn_unsupported_flags() {
    if *USE_HTTP2_CLIENT.get() {
        warnf!("-promscrape.kubernetes.useHTTP2Client is set, but HTTP/2 isn't supported; HTTP/1.1 is used");
    }
}

const SERVICE_ACCOUNT: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Selector {
    pub role: String,
    pub label: String,
    pub field: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Namespaces {
    own_namespace: bool,
    names: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct AttachMetadata {
    node: bool,
    namespace: bool,
}

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#kubernetes_sd_config>
#[derive(Default)]
struct SdConfig {
    api_server: String,
    role: String,
    kubeconfig_file: String,
    http: HttpClientConfig,
    proxy_url: Option<ProxyUrl>,
    namespaces: Namespaces,
    selectors: Vec<Selector>,
    attach_metadata: Option<AttachMetadata>,
    state: Runtime<Option<Result<Arc<ApiWatcher>, String>>>,
}

impl PartialEq for SdConfig {
    fn eq(&self, o: &Self) -> bool {
        (&self.api_server, &self.role, &self.kubeconfig_file, &self.http)
            == (&o.api_server, &o.role, &o.kubeconfig_file, &o.http)
            && (&self.proxy_url, &self.namespaces, &self.selectors, &self.attach_metadata)
                == (&o.proxy_url, &o.namespaces, &o.selectors, &o.attach_metadata)
    }
}

fn boolean(v: &Yaml, key: &str) -> Result<bool> {
    if v.is_null() { Ok(false) } else { yaml::boolean(v, key) }
}

fn string(v: &Yaml, key: &str) -> Result<String> {
    if v.is_null() { Ok(String::new()) } else { yaml::string(v, key) }
}

fn parse_namespaces(v: &Yaml) -> Result<Namespaces> {
    let mut n = Namespaces::default();
    yaml::fill(v, "kubernetes.Namespaces", |key, v| {
        match key {
            "own_namespace" => n.own_namespace = boolean(v, key)?,
            "names" => n.names = yaml::string_list(v, key)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(n)
}

fn parse_selectors(v: &Yaml) -> Result<Vec<Selector>> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let items = v.as_vec().context("selectors must be a list")?;
    let selector = |v: &Yaml| {
        let mut s = Selector::default();
        yaml::fill(v, "kubernetes.Selector", |key, v| {
            let field = match key {
                "role" => &mut s.role,
                "label" => &mut s.label,
                "field" => &mut s.field,
                _ => return Ok(false),
            };
            *field = string(v, key)?;
            Ok(true)
        })?;
        Ok(s)
    };
    items.iter().map(selector).collect()
}

fn parse_attach_metadata(v: &Yaml) -> Result<Option<AttachMetadata>> {
    if v.is_null() {
        return Ok(None);
    }
    let mut a = AttachMetadata::default();
    yaml::fill(v, "kubernetes.AttachMetadata", |key, v| {
        match key {
            "node" => a.node = boolean(v, key)?,
            "namespace" => a.namespace = boolean(v, key)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(Some(a))
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "kubernetes.SDConfig", |key, v| {
            match key {
                "api_server" => c.api_server = string(v, key)?,
                "role" => c.role = string(v, key)?,
                "kubeconfig_file" => c.kubeconfig_file = string(v, key)?,
                "proxy_url" => c.proxy_url = parse_proxy_url(v)?,
                "namespaces" => c.namespaces = parse_namespaces(v)?,
                "selectors" => c.selectors = parse_selectors(v)?,
                "attach_metadata" => c.attach_metadata = parse_attach_metadata(v)?,
                _ => return c.http.set_yaml_field(key, v),
            }
            Ok(true)
        })?;
        Ok(c)
    }

    fn role(&self) -> &str {
        if self.role == "endpointslices" { "endpointslice" } else { &self.role }
    }

    /// The API server with the auth and proxy of its requests.
    fn connection(&self, base_dir: &str) -> Result<(String, AuthConfig, Option<ProxyUrl>)> {
        let cc = &self.http;
        let secrets = secrets_of(&cc.bearer_token, &cc.authorization, &cc.basic_auth, &cc.oauth2, &cc.headers);
        let auth =
            cc.new_config(base_dir).map_err(|e| anyhow!("cannot parse auth config: {:#}", hide(&e, &secrets)))?;
        let mut auth = Some(auth);
        let mut api_server = self.api_server.clone();
        let mut proxy_url = self.proxy_url.clone();
        let base = Options {
            base_dir: base_dir.to_owned(),
            oauth2: cc.oauth2.clone(),
            headers: cc.headers.clone(),
            ..Options::default()
        };
        if !self.kubeconfig_file.is_empty() {
            let file = redact_url(&self.kubeconfig_file);
            if !api_server.is_empty() {
                bail!(
                    "`api_server: {:?}` and `kubeconfig_file: {file:?}` options cannot be set simultaneously",
                    redact_url(&api_server)
                );
            }
            let kc = kubeconfig::new_kube_config(&self.kubeconfig_file)
                .context("cannot build kube config from the specified `kubeconfig_file` config option")?;
            let token = kc.token.clone();
            let password = kc.basic_auth.as_ref().and_then(|b| b.password.clone()).unwrap_or_default().0;
            let opts = Options {
                basic_auth: kc.basic_auth,
                bearer_token: kc.token,
                bearer_token_file: kc.token_file,
                tls_config: kc.tls_config,
                ..base
            };
            auth = Some(opts.new_config().map_err(|e| {
                let mut all = secrets.clone();
                all.extend([token.as_str(), password.as_str()]);
                anyhow!("cannot initialize auth config from `kubeconfig_file: {file:?}`: {:#}", hide(&e, &all))
            })?);
            api_server = kc.server;
            proxy_url = kc.proxy_url;
        } else if api_server.is_empty() {
            // The pod is running in k8s: use its service account.
            let host = std::env::var("KUBERNETES_SERVICE_HOST").unwrap_or_default();
            let port = std::env::var("KUBERNETES_SERVICE_PORT").unwrap_or_default();
            if host.is_empty() {
                bail!(
                    "cannot find KUBERNETES_SERVICE_HOST env var; it must be defined when running in k8s; probably, `kubernetes_sd_config->api_server` is missing in Prometheus configs?"
                );
            }
            if port.is_empty() {
                bail!(
                    "cannot find KUBERNETES_SERVICE_PORT env var; it must be defined when running in k8s; KUBERNETES_SERVICE_HOST={host:?}"
                );
            }
            api_server = format!("https://{}", join_host_port(&host, &port));
            let opts = Options {
                bearer_token_file: format!("{SERVICE_ACCOUNT}/token"),
                tls_config: Some(TlsConfig { ca_file: format!("{SERVICE_ACCOUNT}/ca.crt"), ..TlsConfig::default() }),
                ..base
            };
            auth = Some(opts.new_config().map_err(|e| {
                let e = hide(&e, &secrets);
                anyhow!(
                    "cannot initialize service account auth: {e:#}; probably, `kubernetes_sd_config->api_server` is missing in Prometheus configs?"
                )
            })?);
        }
        if !api_server.contains("://") {
            let proto = if cc.tls_config.is_some() { "https" } else { "http" };
            api_server = format!("{proto}://{api_server}");
        }
        let api_server = api_server.trim_end_matches('/').to_owned();
        let auth = auth.context("BUG: missing auth config")?;
        Ok((api_server, auth, proxy_url))
    }

    fn new_api_watcher(&self, base_dir: &str, swc_func: &ScrapeWorkFunc) -> Result<Arc<ApiWatcher>> {
        let role = self.role();
        if !matches!(role, "node" | "pod" | "service" | "endpoints" | "endpointslice" | "ingress") {
            bail!(
                "unexpected `role`: {role:?}; must be one of `node`, `pod`, `service`, `endpoints`, `endpointslice` or `ingress`"
            );
        }
        let (api_server, auth, proxy_url) = self.connection(base_dir)?;
        let mut namespaces = self.namespaces.names.clone();
        if namespaces.is_empty() && self.namespaces.own_namespace {
            let namespace = std::fs::read_to_string(format!("{SERVICE_ACCOUNT}/namespace")).context(
                "cannot initialize Kubernetes API watcher: cannot determine namespace for the current pod according to `own_namespace: true` option in kubernetes_sd_config",
            )?;
            namespaces = vec![namespace];
        }
        let (node, namespace) = match &self.attach_metadata {
            Some(a) => (a.node, a.namespace),
            None => (*ATTACH_NODE_METADATA_ALL.get(), *ATTACH_NAMESPACE_METADATA_ALL.get()),
        };
        let gw = get_group_watcher(
            &api_server,
            auth,
            namespaces,
            self.selectors.clone(),
            node,
            namespace,
            proxy_url.and_then(|p| p.url),
        );
        Ok(ApiWatcher::new(gw, role, Arc::clone(swc_func)))
    }

    fn api_watcher(&self) -> Option<Result<Arc<ApiWatcher>, String>> {
        self.state.0.lock().clone()
    }
}

impl super::SdConfig for SdConfig {
    fn get_labels(&self, _base_dir: &str) -> Result<Vec<Labels<'static>>> {
        bail!("BUG: kubernetes_sd_configs build their targets themselves")
    }

    fn get_scrape_work_objects(&self) -> Option<Result<Vec<Arc<ScrapeWork>>>> {
        Some(match self.api_watcher() {
            Some(Ok(aw)) => Ok(aw.get_scrape_work_objects()),
            Some(Err(e)) => Err(anyhow!("{e}")),
            None => Ok(Vec::new()),
        })
    }

    fn must_start(&self, base_dir: &str, new_scrape_work: &ScrapeWorkFunc) {
        let started = self.new_api_watcher(base_dir, new_scrape_work);
        let started = started.map_err(|e| format!("cannot create API config for kubernetes: {e:#}"));
        if let Ok(aw) = &started {
            aw.must_start();
        }
        *self.state.0.lock() = Some(started);
    }

    fn must_stop(&self) {
        if let Some(Ok(aw)) = self.state.0.lock().take() {
            aw.must_stop();
        }
    }

    fn to_yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put_str(&mut h, "api_server", &self.api_server);
        put(&mut h, "role", text(self.role.as_str()));
        put_str(&mut h, "kubeconfig_file", &self.kubeconfig_file);
        self.http.to_yaml(&mut h);
        put_proxy_url(&mut h, &self.proxy_url);
        if self.namespaces != Namespaces::default() {
            let mut n = Hash::new();
            put(&mut n, "own_namespace", plain(self.namespaces.own_namespace));
            put_list(&mut n, "names", &self.namespaces.names);
            if self.namespaces.names.is_empty() {
                put(&mut n, "names", Yaml::Array(Vec::new()));
            }
            put(&mut h, "namespaces", Yaml::Hash(n));
        }
        if !self.selectors.is_empty() {
            let selector = |s: &Selector| {
                let mut m = Hash::new();
                put(&mut m, "role", text(s.role.as_str()));
                put(&mut m, "label", text(s.label.as_str()));
                put(&mut m, "field", text(s.field.as_str()));
                Yaml::Hash(m)
            };
            put(&mut h, "selectors", Yaml::Array(self.selectors.iter().map(selector).collect()));
        }
        if let Some(a) = &self.attach_metadata {
            let mut m = Hash::new();
            put(&mut m, "node", plain(a.node));
            put(&mut m, "namespace", plain(a.namespace));
            put(&mut h, "attach_metadata", Yaml::Hash(m));
        }
        finish(h)
    }

    fn eq_config(&self, other: &dyn super::SdConfig) -> bool {
        same(self, other)
    }
}

register!("kubernetes_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
#[path = "api_watcher_tests.rs"]
mod api_watcher;
#[cfg(test)]
#[path = "scrape_work_tests.rs"]
mod scrape_work;
