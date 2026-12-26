//! `lib/promscrape/discovery/kuma`.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde::Deserialize;
use vm_http::client::{Request, Response};
use vm_http::promauth::yaml;
use vm_http::url::Url;
use vm_protocol::promutil::Labels;
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_runtime::{errorf, flag};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, finish, from_json, opt_string, put_str, register};
use super::lazy::Lazy;
use crate::discoveryutil::{Client, ConfigKey, sanitize_label_name};
use crate::redact::redact_url;
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.kumaSDCheckInterval", Duration::from_secs(30),
    "Interval for checking for changes in kuma service discovery. This works only if kuma_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#kuma_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#kuma_sd_config>
#[derive(Default, PartialEq)]
struct SdConfig {
    key: ConfigKey,
    server: String,
    client_id: String,
    settings: HttpSettings,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DiscoveryResponse {
    version_info: String,
    resources: Vec<Resource>,
    nonce: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Resource {
    mesh: String,
    service: String,
    targets: Vec<Target>,
    labels: BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Target {
    name: String,
    scheme: String,
    address: String,
    metrics_path: String,
    labels: BTreeMap<String, String>,
}

/// The targets, the version and the nonce of a discovery response.
fn parse_targets_labels(data: &[u8]) -> Result<(Vec<Labels<'static>>, String, String)> {
    let resp: DiscoveryResponse = from_json(data)?;
    let mut ms = Vec::new();
    for r in &resp.resources {
        for t in &r.targets {
            let mut m = Labels::new(8 + r.labels.len() + t.labels.len());
            m.add("instance", &t.name);
            m.add("__address__", &t.address);
            m.add("__scheme__", &t.scheme);
            m.add("__metrics_path__", &t.metrics_path);
            m.add("__meta_kuma_dataplane", &t.name);
            m.add("__meta_kuma_mesh", &r.mesh);
            m.add("__meta_kuma_service", &r.service);
            for (k, v) in r.labels.iter().chain(&t.labels) {
                m.add(format!("__meta_kuma_label_{}", sanitize_label_name(k)), v);
            }
            m.remove_duplicates();
            ms.push(m);
        }
    }
    Ok((ms, resp.version_info, resp.nonce))
}

/// The API server and the path of the monitoring assignments.
fn get_api_server_path(server_url: &str) -> Result<(String, String)> {
    if server_url.is_empty() {
        bail!("missing server url");
    }
    let server_url = if server_url.contains("://") { server_url.to_owned() } else { format!("http://{server_url}") };
    let u = Url::parse(&server_url).map_err(|_| anyhow!("cannot parse server url={:?}", redact_url(&server_url)))?;
    let uri = u.request_uri();
    let (mut path, query) = match uri.split_once('?') {
        Some((path, query)) => (path.to_owned(), Some(query)),
        None => (uri.clone(), None),
    };
    if !path.ends_with('/') {
        path.push('/');
    }
    path.push_str("v3/discovery:monitoringassignments");
    if let Some(query) = query.filter(|q| !q.is_empty()) {
        path = format!("{path}?{query}");
    }
    Ok((format!("{}://{}", u.scheme, u.host), path))
}

struct Watcher {
    client: Client,
    client_id: String,
    api_path: String,
    labels: Mutex<Arc<Vec<Labels<'static>>>>,
    /// The version and the nonce of the last response.
    latest: Mutex<(String, String)>,
    fetch_errors: Arc<Counter>,
    parse_errors: Arc<Counter>,
}

impl Watcher {
    fn update_targets_labels(&self) -> Result<()> {
        let (version, nonce) = self.latest.lock().clone();
        let body = serde_json::json!({
            "version_info": version,
            "node": {"id": self.client_id},
            "resource_names": null,
            "type_url": "type.googleapis.com/kuma.observability.v1.MonitoringAssignment",
            "response_nonce": nonce,
        });
        let body: Arc<[u8]> = body.to_string().into_bytes().into();
        let post = |req: &mut Request| {
            req.method = "POST".to_owned();
            req.body = Some(Arc::clone(&body));
            req.headers.set("Accept", "application/json");
            req.headers.set("Content-Type", "application/json");
        };
        let not_modified = AtomicBool::new(false);
        let inspect = |resp: &mut Response| {
            if resp.status == 304 {
                resp.status = 200;
                not_modified.store(true, Ordering::Relaxed);
            }
        };
        let ctx = self.client.context();
        let data = self
            .client
            .get_api_response_with_params_ctx(ctx, &self.api_path, Some(&post), Some(&inspect))
            .map_err(|e| {
                self.fetch_errors.inc();
                anyhow!("error when reading Kuma discovery response: {e:#}")
            })?;
        if not_modified.load(Ordering::Relaxed) {
            return Ok(());
        }
        let (labels, version, nonce) = parse_targets_labels(&data).map_err(|e| {
            self.parse_errors.inc();
            let server = redact_url(self.client.api_server());
            anyhow!("cannot parse Kuma discovery response of {} bytes received from {server:?}: {e}", data.len())
        })?;
        *self.labels.lock() = Arc::new(labels);
        *self.latest.lock() = (version, nonce);
        Ok(())
    }

    fn run(&self, interval: Duration) {
        while self.client.context().sleep(interval) {
            if let Err(e) = self.update_targets_labels()
                && !self.client.context().is_canceled()
            {
                errorf!(
                    "there was an error when discovering Kuma targets, so preserving the previous targets; error: {:#}",
                    e
                );
            }
        }
    }
}

struct ApiConfig {
    watcher: Arc<Watcher>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "kuma.SDConfig", |key, v| {
            match key {
                "server" => c.server = opt_string(v, key)?.unwrap_or_default(),
                "client_id" => c.client_id = opt_string(v, key)?.unwrap_or_default(),
                _ => return c.settings.set_yaml_field(key, v),
            }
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
        let shown = redact_url(&self.server).into_owned();
        let (api_server, api_path) =
            get_api_server_path(&self.server).map_err(|e| anyhow!("cannot parse server {shown:?}: {e:#}"))?;
        let client = self.settings.new_client(base_dir, &api_server)?;
        let mut client_id = self.client_id.clone();
        if client_id.is_empty() {
            client_id = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_owned();
        }
        if client_id.is_empty() {
            client_id = "vmagent".to_owned();
        }
        let counter = |kind: &str| {
            get_or_create_counter(&format!("promscrape_discovery_kuma_errors_total{{type=\"{kind}\",url={shown:?}}}"))
        };
        let watcher = Arc::new(Watcher {
            client,
            client_id,
            api_path,
            labels: Mutex::default(),
            latest: Mutex::default(),
            fetch_errors: counter("fetch"),
            parse_errors: counter("parse"),
        });
        if let Err(e) = watcher.update_targets_labels() {
            watcher.client.stop();
            return Err(anyhow!("cannot discover Kuma targets: {e:#}"));
        }
        let worker = Arc::clone(&watcher);
        let interval = *SD_CHECK_INTERVAL.get();
        let thread = std::thread::spawn(move || worker.run(interval));
        Ok(ApiConfig { watcher, thread: Mutex::new(Some(thread)) })
    }

    fn labels(&self, api: &ApiConfig) -> Result<Vec<Labels<'static>>> {
        Ok(api.watcher.labels.lock().as_ref().clone())
    }

    fn stop(api: &ApiConfig) {
        api.watcher.client.stop();
        if let Some(t) = api.thread.lock().take() {
            let _ = t.join();
        }
    }

    fn yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "server", text(self.server.as_str()));
        put_str(&mut h, "client_id", &self.client_id);
        self.settings.to_yaml(&mut h);
        finish(h)
    }
}

register!("kuma_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
mod tests;
