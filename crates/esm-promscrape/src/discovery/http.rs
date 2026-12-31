//! `lib/promscrape/discovery/http`: the targets of an HTTP SD endpoint.
use std::collections::BTreeMap;
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_http::promauth::yaml;
use esm_http::url::Url;
use esm_protocol::promutil::Labels;
use esm_runtime::flag;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use parking_lot::Mutex;
use serde::Deserialize;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::common::{HttpSettings, Runtime, finish, from_json, register, same};
use crate::discoveryutil::Client;
use crate::redact::redact_url;
use crate::yamlconv::{put, text};

flag!(pub(crate) SD_CHECK_INTERVAL: Duration, "promscrape.httpSDCheckInterval", Duration::from_secs(60),
    "Interval for checking for changes in http endpoint service discovery. This works only if http_sd_configs is configured in '-promscrape.config' file. See https://docs.victoriametrics.com/victoriametrics/sd_configs/#http_sd_configs for details");

/// <https://prometheus.io/docs/prometheus/latest/configuration/configuration/#http_sd_config>
#[derive(Default)]
struct SdConfig {
    url: String,
    settings: HttpSettings,
    state: Runtime<Option<Result<Running, String>>>,
}

impl PartialEq for SdConfig {
    fn eq(&self, o: &Self) -> bool {
        (&self.url, &self.settings) == (&o.url, &o.settings)
    }
}

struct Running {
    cfg: Arc<ApiConfig>,
    /// `None` once stopped; the last targets stay, as in Go.
    worker: Option<JoinHandle<()>>,
}

struct ApiConfig {
    client: Client,
    path: String,
    source_url: String,
    check_interval: Duration,
    fetch_errors: Arc<Counter>,
    parse_errors: Arc<Counter>,
    init_once: Once,
    /// The last parsed response and its targets; locked while refreshing.
    prev_response: Mutex<Option<Vec<u8>>>,
    target_labels: Mutex<Arc<TargetLabels>>,
}

type TargetLabels = Result<Vec<Labels<'static>>, String>;

/// A Prometheus `GroupTarget`: <https://prometheus.io/docs/prometheus/latest/http_sd/>
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct HttpGroupTarget {
    targets: Vec<String>,
    labels: BTreeMap<String, String>,
}

impl ApiConfig {
    fn new(sdc: &SdConfig, base_dir: &str) -> Result<ApiConfig> {
        let auth = sdc.settings.auth(base_dir)?;
        let parsed =
            Url::parse(&sdc.url).map_err(|_| anyhow!("cannot parse http_sd URL: {:?}", redact_url(&sdc.url)))?;
        let api_server = format!("{}://{}", parsed.scheme, parsed.host);
        let client = sdc.settings.client_with_auth(base_dir, &api_server, auth)?;
        let shown = redact_url(&sdc.url);
        let counter = |kind| {
            get_or_create_counter(&format!(
                "promscrape_discovery_http_errors_total{{type=\"{kind}\",url={:?}}}",
                shown.as_ref()
            ))
        };
        Ok(ApiConfig {
            client,
            path: parsed.request_uri(),
            source_url: sdc.url.clone(),
            check_interval: (*SD_CHECK_INTERVAL.get() / 2).max(Duration::from_secs(1)),
            fetch_errors: counter("fetch"),
            parse_errors: counter("parse"),
            init_once: Once::new(),
            prev_response: Mutex::new(None),
            target_labels: Mutex::new(Arc::new(Ok(Vec::new()))),
        })
    }

    fn init(&self) {
        self.init_once.call_once(|| self.refresh_targets_if_needed());
    }

    fn run(&self) {
        self.init();
        while self.client.context().sleep(self.check_interval) {
            self.refresh_targets_if_needed();
        }
    }

    fn set_labels(&self, v: TargetLabels) {
        *self.target_labels.lock() = Arc::new(v);
    }

    fn refresh_targets_if_needed(&self) {
        let mut prev = self.prev_response.lock();
        let data = match self.get_api_response_data() {
            Ok(data) => data,
            // Stopping interrupts the request, which says nothing about the targets.
            Err(_) if self.client.context().is_canceled() && prev.is_some() => return,
            Err(e) => {
                self.set_labels(Err(format!("{e:#}")));
                *prev = None;
                return;
            }
        };
        if prev.as_ref() == Some(&data) {
            return;
        }
        match parse_api_response(&data, redact_url(&self.path).as_ref()) {
            Ok(groups) => {
                // The `__meta_url` label gets stored, so it must not carry credentials.
                self.set_labels(Ok(add_http_target_labels(&groups, &redact_url(&self.source_url))));
                *prev = Some(data);
            }
            Err(e) => {
                *prev = None;
                self.parse_errors.inc();
                self.set_labels(Err(format!("{e:#}")));
            }
        }
    }

    fn get_api_response_data(&self) -> Result<Vec<u8>> {
        let interval = format!("{:.0}", self.check_interval.as_secs_f64());
        self.client
            .get_api_response_with_req_params(&self.path, &|req| {
                req.headers.set("X-Prometheus-Refresh-Interval-Seconds", &interval);
                req.headers.set("Accept", "application/json");
            })
            .map_err(|e| {
                self.fetch_errors.inc();
                anyhow!("cannot read http_sd api response: {e:#}")
            })
    }

    fn get_labels(&self) -> Result<Vec<Labels<'static>>> {
        self.init();
        let labels = Arc::clone(&self.target_labels.lock());
        match labels.as_ref() {
            Ok(v) => Ok(v.clone()),
            Err(e) => bail!("{e}"),
        }
    }
}

fn parse_api_response(data: &[u8], path: &str) -> Result<Vec<HttpGroupTarget>> {
    from_json(data).map_err(|e| anyhow!("cannot parse http_sd api response path={path:?} of {} bytes: {e}", data.len()))
}

fn add_http_target_labels(src: &[HttpGroupTarget], source_url: &str) -> Vec<Labels<'static>> {
    let mut ms = Vec::new();
    for group in src {
        for target in &group.targets {
            let mut m = Labels::from_map(&group.labels);
            m.add("__address__", target);
            m.add("__meta_url", source_url);
            // The labels of the group may repeat the two above.
            m.remove_duplicates();
            ms.push(m);
        }
    }
    ms
}

impl SdConfig {
    fn from_yaml(v: &Yaml) -> Result<Self> {
        let mut c = Self::default();
        yaml::fill(v, "http.SDConfig", |key, v| {
            if key != "url" {
                return c.settings.set_yaml_field(key, v);
            }
            c.url = yaml::string(v, key)?;
            Ok(true)
        })?;
        Ok(c)
    }
}

impl super::SdConfig for SdConfig {
    fn must_start(&self, base_dir: &str, _: &super::ScrapeWorkFunc) {
        let started =
            ApiConfig::new(self, base_dir).map_err(|e| format!("cannot create API config for http_sd: {e:#}"));
        let running = started.map(|cfg| {
            let cfg = Arc::new(cfg);
            let worker = Arc::clone(&cfg);
            Running { cfg, worker: Some(std::thread::spawn(move || worker.run())) }
        });
        *self.state.0.lock() = Some(running);
    }

    fn get_labels(&self, _base_dir: &str) -> Result<Vec<Labels<'static>>> {
        let cfg = match &*self.state.0.lock() {
            Some(Ok(r)) => Arc::clone(&r.cfg),
            Some(Err(e)) => bail!("{e}"),
            None => return Ok(Vec::new()),
        };
        cfg.get_labels()
    }

    fn must_stop(&self) {
        let stopped = match &mut *self.state.0.lock() {
            Some(Ok(r)) => r.worker.take().map(|w| (Arc::clone(&r.cfg), w)),
            _ => None,
        };
        if let Some((cfg, worker)) = stopped {
            cfg.client.stop();
            let _ = worker.join();
        }
    }

    fn to_yaml(&self) -> Yaml {
        let mut h = Hash::new();
        put(&mut h, "url", text(self.url.as_str()));
        self.settings.to_yaml(&mut h);
        finish(h)
    }

    fn eq_config(&self, other: &dyn super::SdConfig) -> bool {
        same(self, other)
    }
}

register!("http_sd_configs", SdConfig, SD_CHECK_INTERVAL);

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
