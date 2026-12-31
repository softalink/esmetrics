//! Reading the config structs from YAML, as `yaml.UnmarshalStrict` does.
use anyhow::{Context, Result, anyhow, bail};
use esm_http::promauth::yaml;
use esm_http::proxy::ProxyUrl;
use esm_protocol::promrelabel::{RelabelConfig, relabel_configs_from_yaml};
use esm_protocol::promutil::{Duration, Labels};
use esm_runtime::envtemplate;
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::{Config, FileSdConfig, GlobalConfig, ScrapeConfig, StaticConfig};
use crate::discovery::{self, SD_KEYS};
use crate::redact::redact_url;
use crate::yamlconv::emit;

fn document(data: &[u8]) -> Result<Yaml> {
    let data = std::str::from_utf8(data).map_err(|_| anyhow!("yaml: invalid UTF-8"))?;
    merge_keys(yaml::parse(data.strip_prefix('\u{feff}').unwrap_or(data))?)
}

/// Resolves the `<<` merge keys like yaml.v2: the entries are applied in document order, so
/// that the later ones win, and the first of a list of mappings wins over the next ones.
fn merge_keys(v: Yaml) -> Result<Yaml> {
    Ok(match v {
        Yaml::Array(items) => Yaml::Array(items.into_iter().map(merge_keys).collect::<Result<_>>()?),
        Yaml::Hash(h) => {
            let mut out = Hash::new();
            for (k, v) in h {
                let v = merge_keys(v)?;
                // A quoted `<<` is an ordinary key.
                if !matches!(&k, Yaml::Real(k) if k == "<<") {
                    out.insert(k, v);
                    continue;
                }
                let sources = match v {
                    Yaml::Array(items) => items,
                    v => vec![v],
                };
                for source in sources.into_iter().rev() {
                    let Yaml::Hash(source) = source else {
                        bail!("yaml: map merge requires map or sequence of maps as the value");
                    };
                    out.extend(source);
                }
            }
            Yaml::Hash(out)
        }
        v => v,
    })
}

/// Like [`yaml::fill`], ignoring unknown fields unless `strict`.
fn fill(v: &Yaml, type_name: &str, strict: bool, mut set: impl FnMut(&str, &Yaml) -> Result<bool>) -> Result<()> {
    yaml::fill(v, type_name, |k, v| Ok(set(k, v)? || !strict))
}

fn int(v: &Yaml, field: &str) -> Result<i64> {
    match v {
        Yaml::Null => Ok(0),
        Yaml::Real(s) => s
            .replace('_', "")
            .parse()
            .map_err(|_| anyhow!("yaml: cannot unmarshal {s:?} into field {field} of type int")),
        _ => bail!("yaml: cannot unmarshal into field {field} of type int"),
    }
}

fn optional<T>(v: &Yaml, parse: impl FnOnce(&Yaml) -> Result<T>) -> Result<Option<T>> {
    if v.is_null() { Ok(None) } else { parse(v).map(Some) }
}

fn duration(v: &Yaml, field: &str) -> Result<Option<Duration>> {
    optional(v, |v| Duration::parse(&yaml::string(v, field)?))
}

fn list<T>(v: &Yaml, type_name: &str, parse: impl Fn(&Yaml) -> Result<T>) -> Result<Vec<T>> {
    match v {
        Yaml::Null => Ok(Vec::new()),
        Yaml::Array(items) => items.iter().map(parse).collect(),
        _ => bail!("yaml: cannot unmarshal into {type_name}"),
    }
}

const RELABEL_KEYS: [&str; 10] = [
    "if",
    "action",
    "source_labels",
    "separator",
    "target_label",
    "regex",
    "modulus",
    "replacement",
    "match",
    "labels",
];

/// The rules are read by `esm_protocol`, which takes YAML text.
/// Parses a list of relabeling rules. Unless `strict`, their unknown fields are ignored.
pub fn relabel_configs(v: &Yaml, strict: bool) -> Result<Vec<RelabelConfig>> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let mut v = v.clone();
    if !strict && let Yaml::Array(items) = &mut v {
        for item in items {
            if let Yaml::Hash(h) = item {
                *h = h
                    .iter()
                    .filter(|(k, _)| RELABEL_KEYS.iter().any(|x| yaml::string(k, "key").is_ok_and(|k| k == *x)))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<Hash>();
            }
        }
    }
    relabel_configs_from_yaml(emit(&v).as_bytes())
}

fn labels(v: &Yaml) -> Result<Option<Labels<'static>>> {
    optional(v, |v| {
        let entries = yaml::mapping(v, "map[string]string")?;
        let entries =
            entries.into_iter().map(|(k, v)| Ok((k, yaml::string(v, "labels")?))).collect::<Result<Vec<_>>>()?;
        Ok(Labels::from_map(entries))
    })
}

fn global(v: &Yaml, strict: bool) -> Result<GlobalConfig> {
    let mut c = GlobalConfig::default();
    fill(v, "promscrape.GlobalConfig", strict, |k, v| {
        match k {
            "label_limit" => c.label_limit = int(v, k)?,
            "sample_limit" => c.sample_limit = int(v, k)?,
            "scrape_interval" => c.scrape_interval = duration(v, k)?,
            "scrape_timeout" => c.scrape_timeout = duration(v, k)?,
            "external_labels" => c.external_labels = labels(v)?,
            "relabel_configs" => c.relabel_configs = relabel_configs(v, strict)?,
            "metric_relabel_configs" => c.metric_relabel_configs = relabel_configs(v, strict)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(c)
}

fn static_config(v: &Yaml, strict: bool) -> Result<StaticConfig> {
    let mut c = StaticConfig::default();
    fill(v, "promscrape.StaticConfig", strict, |k, v| {
        match k {
            "targets" => c.targets = yaml::string_list(v, k)?,
            "labels" => c.labels = labels(v)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(c)
}

fn file_sd_config(v: &Yaml, strict: bool) -> Result<FileSdConfig> {
    let mut c = FileSdConfig::default();
    fill(v, "promscrape.FileSDConfig", strict, |k, v| {
        match k {
            "files" => c.files = yaml::string_list(v, k)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(c)
}

fn proxy_url(s: &str) -> Result<ProxyUrl> {
    // The parse errors repeat the URL with its password.
    s.parse().map_err(|_| {
        anyhow!("cannot parse proxy_url={:?}; want an http, https, socks5 or tls+socks5 URL", redact_url(s))
    })
}

fn scrape_config(v: &Yaml, strict: bool) -> Result<Option<ScrapeConfig>> {
    if v.is_null() {
        return Ok(None);
    }
    let mut c = ScrapeConfig::default();
    fill(v, "promscrape.ScrapeConfig", strict, |k, v| {
        match k {
            "job_name" => c.job_name = yaml::string(v, k)?,
            "scrape_interval" => c.scrape_interval = duration(v, k)?,
            "scrape_timeout" => c.scrape_timeout = duration(v, k)?,
            "max_scrape_size" => c.max_scrape_size = yaml::string(v, k)?,
            "metrics_path" => c.metrics_path = yaml::string(v, k)?,
            "honor_labels" => c.honor_labels = yaml::boolean(v, k)?,
            "honor_timestamps" => c.honor_timestamps = yaml::boolean(v, k)?,
            "scheme" => c.scheme = yaml::string(v, k)?,
            "params" => {
                c.params = yaml::mapping(v, "map[string][]string")?
                    .into_iter()
                    .map(|(name, v)| Ok((name, yaml::string_list(v, k)?)))
                    .collect::<Result<_>>()?;
            }
            "proxy_url" => c.proxy_url = optional(v, |v| proxy_url(&yaml::string(v, k)?))?,
            "relabel_configs" => c.relabel_configs = relabel_configs(v, strict)?,
            "metric_relabel_configs" => c.metric_relabel_configs = relabel_configs(v, strict)?,
            "sample_limit" => c.sample_limit = int(v, k)?,
            "label_limit" => c.label_limit = int(v, k)?,
            "enable_compression" => c.enable_compression = optional(v, |v| yaml::boolean(v, k))?,
            "file_sd_configs" => {
                c.file_sd_configs = list(v, "[]promscrape.FileSDConfig", |v| file_sd_config(v, strict))?;
            }
            "static_configs" => {
                c.static_configs = list(v, "[]promscrape.StaticConfig", |v| static_config(v, strict))?;
            }
            "disable_compression" => c.disable_compression = yaml::boolean(v, k)?,
            "disable_keepalive" => c.disable_keep_alive = yaml::boolean(v, k)?,
            "stream_parse" => c.stream_parse = yaml::boolean(v, k)?,
            "scrape_align_interval" => c.scrape_align_interval = duration(v, k)?,
            "scrape_offset" => c.scrape_offset = duration(v, k)?,
            "series_limit" => c.series_limit = optional(v, |v| int(v, k))?,
            "no_stale_markers" => c.no_stale_markers = optional(v, |v| yaml::boolean(v, k))?,
            _ => {
                if let Some(kind) = SD_KEYS.iter().position(|x| *x == k) {
                    let entries = list(v, k, |v| discovery::parse(kind, v, strict))?;
                    if !entries.is_empty() {
                        c.sd_configs.insert(kind, entries);
                    }
                    return Ok(true);
                }
                return Ok(c.http_client_config.set_yaml_field(k, v)? || c.proxy_client_config.set_yaml_field(k, v)?);
            }
        }
        Ok(true)
    })?;
    Ok(Some(c))
}

/// The content of a `scrape_config_files` file.
pub(super) fn scrape_configs(data: &[u8], strict: bool) -> Result<Vec<Option<ScrapeConfig>>> {
    list(&document(data)?, "[]*promscrape.ScrapeConfig", |v| scrape_config(v, strict))
}

/// The content of a `file_sd_configs` file.
pub(super) fn static_configs(data: &[u8]) -> Result<Vec<StaticConfig>> {
    list(&document(data)?, "[]promscrape.StaticConfig", |v| static_config(v, true))
}

impl Config {
    /// Replaces `%{ENV}` placeholders and reads the YAML. Returns the `scrape_configs`,
    /// where `None` stands for a `null` entry.
    pub(crate) fn unmarshal(&mut self, data: &[u8], strict: bool) -> Result<Vec<Option<ScrapeConfig>>> {
        let data = envtemplate::replace_bytes(data);
        let mut raw = Vec::new();
        let res = document(&data).and_then(|doc| {
            fill(&doc, "promscrape.Config", strict, |k, v| {
                match k {
                    "global" => self.global = global(v, strict).context("cannot parse `global`")?,
                    "scrape_configs" => {
                        raw = list(v, "[]*promscrape.ScrapeConfig", |v| scrape_config(v, strict))?;
                    }
                    "scrape_config_files" => self.scrape_config_files = yaml::string_list(v, k)?,
                    _ => return Ok(false),
                }
                Ok(true)
            })
        });
        match res {
            Ok(()) => Ok(raw),
            Err(e) if strict => Err(anyhow!(
                "{e:#}; pass -promscrape.config.strictParse=false command-line flag for ignoring unknown fields in yaml config"
            )),
            Err(e) => Err(e),
        }
    }
}
