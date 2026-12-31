//! The `-promscrape.config` file: <https://prometheus.io/docs/prometheus/latest/configuration/configuration/>.
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_http::promauth::{HttpClientConfig, ProxyClientConfig};
use esm_http::proxy::ProxyUrl;
use esm_protocol::promrelabel::{RelabelConfig, relabel_configs_to_yaml};
use esm_protocol::promutil::{Duration, Labels};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{clock, envtemplate, errorf, fscore, infof};

use crate::discovery::{ScrapeWorkFunc, SdConfig};
use crate::flags::{DRY_RUN, PROMSCRAPE_CONFIG_FILE, STRICT_PARSE};
use crate::glob::glob;
use crate::redact::{read_file_or_http, redact_url};
use crate::targetstatus::tsm_global;

mod marshal;
mod parse;
mod swc;
mod targets;

pub use parse::relabel_configs;

pub(crate) use swc::ScrapeWorkConfig;
#[cfg(test)]
pub(crate) use swc::merge_labels;

/// The essential parts of a Prometheus config.
#[derive(Default)]
pub(crate) struct Config {
    pub(crate) global: GlobalConfig,
    pub(crate) scrape_configs: Vec<Arc<ScrapeConfig>>,
    pub(crate) scrape_config_files: Vec<String>,
    /// The directory the config was loaded from.
    pub(crate) base_dir: String,
}

fn seconds_since(start_nanos: i64) -> f64 {
    (clock::monotonic_nanos() - start_nanos) as f64 / 1e9
}

/// The `global` section.
#[derive(Clone, Default)]
pub(crate) struct GlobalConfig {
    pub label_limit: i64,
    pub sample_limit: i64,
    pub scrape_interval: Option<Duration>,
    pub scrape_timeout: Option<Duration>,
    pub external_labels: Option<Labels<'static>>,
    pub relabel_configs: Vec<RelabelConfig>,
    pub metric_relabel_configs: Vec<RelabelConfig>,
}

/// `RelabelConfig` has no equality of its own.
fn eq_relabel_configs(a: &[RelabelConfig], b: &[RelabelConfig]) -> bool {
    a.len() == b.len() && relabel_configs_to_yaml(a) == relabel_configs_to_yaml(b)
}

impl PartialEq for GlobalConfig {
    fn eq(&self, o: &Self) -> bool {
        self.label_limit == o.label_limit
            && self.sample_limit == o.sample_limit
            && self.scrape_interval == o.scrape_interval
            && self.scrape_timeout == o.scrape_timeout
            && self.external_labels == o.external_labels
            && eq_relabel_configs(&self.relabel_configs, &o.relabel_configs)
            && eq_relabel_configs(&self.metric_relabel_configs, &o.metric_relabel_configs)
    }
}

/// A `scrape_config` section.
#[derive(Clone, Default)]
pub(crate) struct ScrapeConfig {
    pub job_name: String,
    pub scrape_interval: Option<Duration>,
    pub scrape_timeout: Option<Duration>,
    pub max_scrape_size: String,
    pub metrics_path: String,
    pub honor_labels: bool,
    /// Unlike in Prometheus the default is false, because of the invalid timestamps of
    /// targets such as cadvisor.
    pub honor_timestamps: bool,
    pub scheme: String,
    pub params: BTreeMap<String, Vec<String>>,
    pub http_client_config: HttpClientConfig,
    pub proxy_url: Option<ProxyUrl>,
    pub relabel_configs: Vec<RelabelConfig>,
    pub metric_relabel_configs: Vec<RelabelConfig>,
    pub sample_limit: i64,
    pub label_limit: i64,
    pub enable_compression: Option<bool>,
    /// The `*_sd_configs` of each `discovery::SD_KEYS` index.
    pub sd_configs: BTreeMap<usize, Vec<Arc<dyn SdConfig>>>,
    pub file_sd_configs: Vec<FileSdConfig>,
    pub static_configs: Vec<StaticConfig>,

    // These options are supported only by lib/promscrape.
    pub disable_compression: bool,
    pub disable_keep_alive: bool,
    pub stream_parse: bool,
    pub scrape_align_interval: Option<Duration>,
    pub scrape_offset: Option<Duration>,
    pub series_limit: Option<i64>,
    pub no_stale_markers: Option<bool>,
    pub proxy_client_config: ProxyClientConfig,

    /// Set when the config is loaded.
    pub swc: Option<Arc<ScrapeWorkConfig>>,
}

impl PartialEq for ScrapeConfig {
    fn eq(&self, o: &Self) -> bool {
        let eq_sd = self.sd_configs.len() == o.sd_configs.len()
            && self.sd_configs.iter().zip(&o.sd_configs).all(|((k1, a), (k2, b))| {
                k1 == k2 && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_config(b.as_ref()))
            });
        eq_sd
            && self.job_name == o.job_name
            && self.scrape_interval == o.scrape_interval
            && self.scrape_timeout == o.scrape_timeout
            && self.max_scrape_size == o.max_scrape_size
            && self.metrics_path == o.metrics_path
            && self.honor_labels == o.honor_labels
            && self.honor_timestamps == o.honor_timestamps
            && self.scheme == o.scheme
            && self.params == o.params
            && self.http_client_config == o.http_client_config
            && self.proxy_url == o.proxy_url
            && eq_relabel_configs(&self.relabel_configs, &o.relabel_configs)
            && eq_relabel_configs(&self.metric_relabel_configs, &o.metric_relabel_configs)
            && self.sample_limit == o.sample_limit
            && self.label_limit == o.label_limit
            && self.enable_compression == o.enable_compression
            && self.file_sd_configs == o.file_sd_configs
            && self.static_configs == o.static_configs
            && self.disable_compression == o.disable_compression
            && self.disable_keep_alive == o.disable_keep_alive
            && self.stream_parse == o.stream_parse
            && self.scrape_align_interval == o.scrape_align_interval
            && self.scrape_offset == o.scrape_offset
            && self.series_limit == o.series_limit
            && self.no_stale_markers == o.no_stale_markers
            && self.proxy_client_config == o.proxy_client_config
    }
}

/// `file_sd_configs`; its `refresh_interval` is ignored, see `-promscrape.fileSDCheckInterval`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FileSdConfig {
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StaticConfig {
    pub targets: Vec<String>,
    pub labels: Option<Labels<'static>>,
}

impl Config {
    fn start_scrape_config(&self, sc: &ScrapeConfig) {
        let Some(swc) = sc.swc.clone() else { return };
        let new_scrape_work: ScrapeWorkFunc = Arc::new(move |meta_labels| {
            let target = String::from_utf8_lossy(meta_labels.get("__address__")).into_owned();
            match swc.get_scrape_work(&target, None, Some(meta_labels)) {
                Ok(sw) => sw,
                Err(e) => {
                    errorf!(
                        "cannot create kubernetes_sd_config target {} for job_name={}: {:#}",
                        Quoted(&redact_url(&target)),
                        swc.job_name,
                        e
                    );
                    None
                }
            }
        });
        for sdc in sc.sd_configs.values().flatten() {
            sdc.must_start(&self.base_dir, &new_scrape_work);
        }
    }

    pub(crate) fn must_start(&self) {
        let start = clock::monotonic_nanos();
        infof!("starting service discovery routines...");
        for sc in &self.scrape_configs {
            self.start_scrape_config(sc);
        }
        tsm_global().register_job_names(self.job_names());
        infof!(
            "started {} service discovery routines in {:.3} seconds",
            self.scrape_configs.len(),
            seconds_since(start)
        );
    }

    /// Restarts the discovery of the jobs which differ from `prev`; returns whether there are any.
    pub(crate) fn must_restart(&mut self, prev: &Config) -> bool {
        let start = clock::monotonic_nanos();
        let mut prev_by_name: BTreeMap<&str, &Arc<ScrapeConfig>> =
            prev.scrape_configs.iter().map(|sc| (sc.job_name.as_str(), sc)).collect();
        // A change of the global config restarts all the jobs.
        let need_global_restart = self.global != prev.global;
        let (mut started, mut stopped, mut restarted) = (0, 0, 0);
        for i in 0..self.scrape_configs.len() {
            let sc = Arc::clone(&self.scrape_configs[i]);
            match prev_by_name.remove(sc.job_name.as_str()) {
                None => {
                    self.start_scrape_config(&sc);
                    started += 1;
                }
                // The previous instance is kept, so that it can be stopped later.
                Some(prev_sc) if !need_global_restart && **prev_sc == *sc => {
                    self.scrape_configs[i] = Arc::clone(prev_sc);
                }
                Some(prev_sc) => {
                    prev_sc.must_stop();
                    self.start_scrape_config(&sc);
                    restarted += 1;
                }
            }
        }
        for sc in prev_by_name.into_values() {
            sc.must_stop();
            stopped += 1;
        }
        tsm_global().register_job_names(self.job_names());
        let updated = started + stopped + restarted;
        if updated == 0 {
            return false;
        }
        infof!(
            "updated {} service discovery routines in {:.3} seconds, started={}, stopped={}, restarted={}",
            updated,
            seconds_since(start),
            started,
            stopped,
            restarted
        );
        true
    }

    pub(crate) fn must_stop(&self) {
        let start = clock::monotonic_nanos();
        infof!("stopping service discovery routines...");
        for sc in &self.scrape_configs {
            sc.must_stop();
        }
        infof!(
            "stopped {} service discovery routines in {:.3} seconds",
            self.scrape_configs.len(),
            seconds_since(start)
        );
    }

    fn job_names(&self) -> Vec<String> {
        self.scrape_configs.iter().map(|sc| sc.job_name.clone()).collect()
    }

    /// Parses `data` read from `path`, which anchors the relative paths.
    pub(crate) fn parse_data(&mut self, data: &[u8], path: &str) -> Result<()> {
        self.scrape_configs.clear();
        let strict = *STRICT_PARSE.get();
        let mut raw = self.unmarshal(data, strict).context("cannot unmarshal data")?;
        // As in Go, a URL is taken for a path too. The directory gets into file names, which get
        // logged, so it is made of the URL without its credentials.
        let anchor = if path.contains("://") { redact_url(path) } else { path.into() };
        let abs =
            std::path::absolute(anchor.as_ref()).with_context(|| format!("cannot obtain abs path for {anchor:?}"))?;
        self.base_dir = abs.parent().unwrap_or(Path::new("/")).to_string_lossy().into_owned();

        raw.extend(load_scrape_config_files(&self.base_dir, &self.scrape_config_files, strict)?);
        self.scrape_config_files.clear();

        let mut names = HashSet::new();
        let mut configs = Vec::with_capacity(raw.len());
        for (idx, sc) in raw.into_iter().enumerate() {
            let Some(sc) = sc else { bail!("`scrape_configs` entry=#{idx} cannot have `null` as a value") };
            if !names.insert(sc.job_name.clone()) {
                bail!(
                    "duplicate `job_name` in `scrape_configs` loaded from {}: {}",
                    Quoted(&redact_url(path)),
                    Quoted(&sc.job_name)
                );
            }
            configs.push(sc);
        }
        for mut sc in configs {
            match swc::get_scrape_work_config(&sc, &self.base_dir, &self.global) {
                Ok(swc) => {
                    sc.swc = Some(Arc::new(swc));
                    self.scrape_configs.push(Arc::new(sc));
                }
                Err(e) => errorf!("skipping `scrape_config` for job_name={} because of error: {:#}", sc.job_name, e),
            }
        }
        Ok(())
    }
}

impl ScrapeConfig {
    pub(crate) fn must_stop(&self) {
        for sdc in self.sd_configs.values().flatten() {
            sdc.must_stop();
        }
    }
}

pub(crate) fn load_static_configs(path: &str) -> Result<Vec<StaticConfig>> {
    let shown = redact_url(path).into_owned();
    let data = read_file_or_http(path).with_context(|| format!("cannot read `static_configs` from {shown:?}"))?;
    let data = envtemplate::replace_bytes(&data);
    parse::static_configs(&data).with_context(|| format!("cannot unmarshal `static_configs` from {shown:?}"))
}

/// Loads the config from a file or URL.
pub(crate) fn load_config(path: &str) -> Result<Config> {
    let shown = redact_url(path).into_owned();
    let data = read_file_or_http(path).with_context(|| format!("cannot read Prometheus config from {shown:?}"))?;
    let mut c = Config::default();
    c.parse_data(&data, path).with_context(|| format!("cannot parse Prometheus config from {shown:?}"))?;
    Ok(c)
}

fn load_scrape_config_files(base_dir: &str, files: &[String], strict: bool) -> Result<Vec<Option<ScrapeConfig>>> {
    let mut out = Vec::new();
    for file in files {
        let pattern = fscore::get_filepath(base_dir, file);
        let paths = if pattern.contains('*') {
            match glob(&pattern) {
                Ok(paths) => paths,
                Err(e) => {
                    errorf!(
                        "skipping pattern {} at `scrape_config_files` because of error: {}",
                        Quoted(&redact_url(&pattern)),
                        e
                    );
                    continue;
                }
            }
        } else {
            vec![pattern]
        };
        for path in paths {
            let shown = redact_url(&path).into_owned();
            let data = match read_file_or_http(&path) {
                Ok(data) => envtemplate::replace_bytes(&data),
                Err(e) => {
                    errorf!("skipping {} at `scrape_config_files` because of error: {:#}", Quoted(&shown), e);
                    continue;
                }
            };
            let scs = match parse::scrape_configs(&data, strict) {
                Ok(scs) => scs,
                Err(e) if strict => {
                    return Err(anyhow!(
                        "cannot unmarshal data from `scrape_config_files` {shown}: {e:#}; \
                         pass -promscrape.config.strictParse=false command-line flag for ignoring invalid scrape_config_files"
                    ));
                }
                Err(e) => {
                    errorf!(
                        "skipping {} at `scrape_config_files` because of failure to parse it: {:#}",
                        Quoted(&shown),
                        e
                    );
                    continue;
                }
            };
            if scs.iter().any(Option::is_none) {
                bail!(
                    "unsupported null value at root scrape config entry loaded from `scrape_config_files` {}",
                    Quoted(&shown)
                );
            }
            out.extend(scs);
        }
    }
    Ok(out)
}

/// Checks `-promscrape.config` for errors and unsupported options.
pub fn check_config() -> Result<()> {
    let path = PROMSCRAPE_CONFIG_FILE.get();
    if !path.is_empty() {
        load_config(path)?;
    }
    Ok(())
}

/// Whether `-promscrape.config.dryRun` is set.
pub fn is_dry_run() -> bool {
    *DRY_RUN.get()
}
