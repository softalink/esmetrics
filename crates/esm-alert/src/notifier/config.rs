//! The file of `-notifier.config`.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_http::promauth::{HttpClientConfig, yaml};
use esm_http::url::Url;
use esm_promscrape::discovery::{self, SdConfig};
use esm_promscrape::relabel_configs;
use esm_protocol::promrelabel::{ParsedConfigs, parse_relabel_configs};
use esm_protocol::promutil::{self, Labels};
use esm_runtime::gofmt::Quoted;
use esm_runtime::redact;
use yaml_rust2::Yaml;

use super::alertmanager::ALERT_MANAGER_PATH;
use crate::esmalertutil::{checksum, join_path};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// An entry of `consul_sd_configs` or `dns_sd_configs`.
#[derive(Clone)]
pub(super) struct SdEntry {
    pub config: Arc<dyn SdConfig>,
    pub alert_relabel_configs: Arc<ParsedConfigs>,
}

#[derive(Clone, Default)]
pub(super) struct StaticConfig {
    pub targets: Vec<String>,
    pub http: HttpClientConfig,
    pub alert_relabel_configs: Arc<ParsedConfigs>,
}

#[derive(Clone)]
pub(super) struct Config {
    /// The default scheme of the addresses.
    pub scheme: String,
    /// Goes in front of the path of the API.
    pub path_prefix: String,
    pub consul_sd_configs: Vec<SdEntry>,
    pub dns_sd_configs: Vec<SdEntry>,
    pub static_configs: Vec<StaticConfig>,
    pub http: HttpClientConfig,
    /// For the entities discovered with SD.
    pub relabel_configs: Arc<ParsedConfigs>,
    /// For the labels of alerts.
    pub alert_relabel_configs: Option<Arc<ParsedConfigs>>,
    pub timeout: Duration,
    /// Tells changes of the config.
    pub checksum: String,
    /// The directory of the file.
    pub base_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            scheme: String::new(),
            path_prefix: String::new(),
            consul_sd_configs: Vec::new(),
            dns_sd_configs: Vec::new(),
            static_configs: Vec::new(),
            http: HttpClientConfig::default(),
            relabel_configs: Arc::default(),
            alert_relabel_configs: None,
            timeout: DEFAULT_TIMEOUT,
            checksum: String::new(),
            base_dir: String::new(),
        }
    }
}

fn list<'a>(v: &'a Yaml, field: &str) -> Result<&'a [Yaml]> {
    match v {
        Yaml::Array(items) => Ok(items),
        Yaml::Null => Ok(&[]),
        _ => bail!("yaml: field {field} must be a list"),
    }
}

fn parse_relabeling(v: &Yaml) -> Result<Arc<ParsedConfigs>> {
    parse_relabel_configs(&relabel_configs(v, false)?).map(Arc::new)
}

/// The value of `field` in the mapping `v`.
fn member<'a>(v: &'a Yaml, field: &str) -> Result<Option<&'a Yaml>> {
    Ok(yaml::lenient_mapping(v, "config")?.remove(field))
}

fn parse_sd_entries(key: &str, v: &Yaml) -> Result<Vec<SdEntry>> {
    let parse = |v: &Yaml| {
        let relabeling = member(v, "alert_relabel_configs")?;
        let alert_relabel_configs = relabeling.map_or_else(|| Ok(Arc::default()), parse_relabeling);
        let alert_relabel_configs = alert_relabel_configs.with_context(|| {
            format!("failed to parse alert_relabel_configs in {}", key.strip_suffix('s').unwrap_or(key))
        })?;
        Ok(SdEntry { config: discovery::parse_config(key, v)?, alert_relabel_configs })
    };
    list(v, key)?.iter().map(parse).collect()
}

fn parse_static_config(v: &Yaml) -> Result<StaticConfig> {
    let mut c = StaticConfig::default();
    yaml::fill(v, "notifier.StaticConfig", |key, v| {
        match key {
            "targets" => c.targets = yaml::string_list(v, key)?,
            "alert_relabel_configs" => {
                c.alert_relabel_configs =
                    parse_relabeling(v).context("failed to parse alert_relabel_configs in static_config")?;
            }
            // Unknown fields are ignored here, as in Go.
            _ => {
                c.http.set_yaml_field(key, v)?;
            }
        }
        Ok(true)
    })?;
    Ok(c)
}

impl Config {
    fn from_yaml(v: &Yaml) -> Result<Config> {
        let mut c = Config { scheme: "http".to_owned(), ..Config::default() };
        let mut unknown = Vec::new();
        yaml::fill(v, "notifier.Config", |key, v| {
            match key {
                "scheme" => c.scheme = Some(yaml::string(v, key)?).filter(|s| !s.is_empty()).unwrap_or("http".into()),
                "path_prefix" => c.path_prefix = yaml::string(v, key)?,
                "consul_sd_configs" => c.consul_sd_configs = parse_sd_entries(key, v)?,
                "dns_sd_configs" => c.dns_sd_configs = parse_sd_entries(key, v)?,
                "static_configs" => {
                    c.static_configs = list(v, key)?.iter().map(parse_static_config).collect::<Result<_>>()?;
                }
                "relabel_configs" => {
                    c.relabel_configs = parse_relabeling(v).context("failed to parse relabeling config")?;
                }
                "alert_relabel_configs" => {
                    let configs = parse_relabeling(v).context("failed to parse alert relabeling config")?;
                    c.alert_relabel_configs = (!configs.is_empty()).then_some(configs);
                }
                "timeout" => {
                    let timeout = promutil::Duration::parse(&yaml::string(v, key)?)?.duration();
                    c.timeout = if timeout.is_zero() { DEFAULT_TIMEOUT } else { timeout };
                }
                _ if c.http.set_yaml_field(key, v)? => {}
                _ => unknown.push(key.to_owned()),
            }
            Ok(true)
        })?;
        if !unknown.is_empty() {
            bail!("unknown fields in {}", unknown.join(", "));
        }
        c.checksum = checksum(v);
        Ok(c)
    }
}

pub(super) fn parse_config(path: &str) -> Result<Config> {
    let data = std::fs::read(path).with_context(|| format!("error reading config file: open {path}"))?;
    let v = yaml::parse_documents(&String::from_utf8_lossy(&data))?.into_iter().next().unwrap_or(Yaml::Null);
    if v.is_null() {
        bail!("notifier config must not be null");
    }
    let mut config = Config::from_yaml(&v)?;
    let path = std::path::absolute(path).with_context(|| format!("cannot obtain abs path for {}", Quoted(path)))?;
    config.base_dir = path.parent().unwrap_or(Path::new("/")).to_string_lossy().into_owned();
    Ok(config)
}

/// The URL for the target and its labels; `None` if relabeling drops it.
pub(super) fn parse_labels(
    target: &str,
    meta_labels: &Labels,
    config: &Config,
) -> Result<Option<(String, Labels<'static>)>> {
    let mut labels = merge_labels(target, meta_labels, config);
    config.relabel_configs.apply(&mut labels.labels, 0);
    labels.remove_meta_labels();
    labels.sort();
    let labels = Labels::from_map(labels.labels.iter().map(|l| (&l.name, &l.value)));
    let get = |name: &str| String::from_utf8_lossy(labels.get(name)).into_owned();

    let address = get("__address__");
    if address.is_empty() {
        return Ok(None);
    }
    let mut scheme = get("__scheme__");
    if scheme.is_empty() {
        scheme = "http".to_owned();
    }
    let mut alerts_path = get("__alerts_path__");
    if !alerts_path.starts_with('/') {
        alerts_path.insert(0, '/');
    }
    let address = add_missing_port(&scheme, &address);
    let url = format!("{scheme}://{address}{alerts_path}");
    Url::parse(&url).map_err(|e| {
        anyhow!(
            "invalid url for scheme={} ({}), target={}, metrics_path={}: {e:#}",
            Quoted(&config.scheme),
            Quoted(&scheme),
            Quoted(&redact::url(target)),
            Quoted(&redact::url(&alerts_path)),
        )
    })?;
    Ok(Some((url, labels)))
}

/// The labels of a target without the credentials of its address.
pub(super) fn redact_labels(labels: &Labels) -> Labels<'static> {
    let redact = |name: &[u8], value: &[u8]| {
        let value = String::from_utf8_lossy(value);
        match value.rsplit_once('@') {
            Some((_, host)) if name == b"__address__" => format!("xxxxx@{host}"),
            _ => redact::url(&value).into_owned(),
        }
    };
    Labels::from_map(labels.labels.iter().map(|l| (&l.name, redact(&l.name, &l.value))))
}

fn add_missing_port(scheme: &str, target: &str) -> String {
    match (target.contains(':'), scheme) {
        (true, _) => target.to_owned(),
        (false, "https") => format!("{target}:443"),
        (false, _) => format!("{target}:80"),
    }
}

/// The meta labels with the address of the target, whose scheme and path are optional.
fn merge_labels(target: &str, meta_labels: &Labels, config: &Config) -> Labels<'static> {
    let (scheme, address) = match target.split_once("://") {
        Some((scheme @ ("http" | "https"), address)) => (scheme, address),
        _ => (config.scheme.as_str(), target),
    };
    let (address, path) = match address.find('/') {
        Some(i) => (&address[..i], address[i..].to_owned()),
        None => (address, join_path(&["/", &config.path_prefix, ALERT_MANAGER_PATH])),
    };
    let mut m = Labels::from_map(meta_labels.labels.iter().map(|l| (&l.name, &l.value)));
    m.set("__address__", address);
    m.set("__scheme__", scheme);
    m.set("__alerts_path__", path);
    m
}
