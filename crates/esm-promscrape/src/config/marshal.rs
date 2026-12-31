//! Writing the config back as YAML, for `/config`, in Go's field order and with the secrets masked.
use esm_protocol::promrelabel::{RelabelConfig, relabel_configs_to_yaml};
use esm_protocol::promutil::{Duration, Labels};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use super::{Config, GlobalConfig, ScrapeConfig, StaticConfig};
use crate::discovery::SD_KEYS;
use crate::yamlconv::{emit, mask_secrets, plain, put, text};

/// Where `file_sd_configs` sorts among `SD_KEYS`: before this index.
const FILE_SD_BEFORE: &str = "gce_sd_configs";
/// `static_configs` likewise.
const STATIC_BEFORE: &str = "vultr_sd_configs";

fn put_str(h: &mut Hash, key: &str, v: &str) {
    if !v.is_empty() {
        put(h, key, text(v));
    }
}

fn put_int(h: &mut Hash, key: &str, v: i64) {
    if v != 0 {
        put(h, key, plain(v));
    }
}

fn put_true(h: &mut Hash, key: &str, v: bool) {
    if v {
        put(h, key, plain(true));
    }
}

fn put_duration(h: &mut Hash, key: &str, v: Option<Duration>) {
    // A zero duration marshals as null, which `omitempty` doesn't drop for a pointer.
    if let Some(d) = v {
        let s = d.to_yaml_string();
        put(h, key, if s.is_empty() { Yaml::Null } else { text(s) });
    }
}

fn labels(l: &Labels) -> Yaml {
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let sorted: std::collections::BTreeMap<String, String> =
        l.labels.iter().map(|l| (s(&l.name), s(&l.value))).collect();
    Yaml::Hash(sorted.into_iter().map(|(k, v)| (text(k), text(v))).collect())
}

fn strings(v: &[String]) -> Yaml {
    Yaml::Array(v.iter().map(text).collect())
}

fn put_relabel_configs(h: &mut Hash, key: &str, rcs: &[RelabelConfig]) {
    if rcs.is_empty() {
        return;
    }
    let yaml = relabel_configs_to_yaml(rcs);
    let v = esm_http::promauth::yaml::parse(&yaml).unwrap_or_else(|_| text(yaml));
    put(h, key, v);
}

fn global(c: &GlobalConfig) -> Hash {
    let mut h = Hash::new();
    put_int(&mut h, "label_limit", c.label_limit);
    put_int(&mut h, "sample_limit", c.sample_limit);
    put_duration(&mut h, "scrape_interval", c.scrape_interval);
    put_duration(&mut h, "scrape_timeout", c.scrape_timeout);
    if let Some(l) = c.external_labels.as_ref().filter(|l| !l.is_empty()) {
        put(&mut h, "external_labels", labels(l));
    }
    put_relabel_configs(&mut h, "relabel_configs", &c.relabel_configs);
    put_relabel_configs(&mut h, "metric_relabel_configs", &c.metric_relabel_configs);
    h
}

fn static_config(c: &StaticConfig) -> Yaml {
    let mut h = Hash::new();
    put(&mut h, "targets", strings(&c.targets));
    if let Some(l) = c.labels.as_ref().filter(|l| !l.is_empty()) {
        put(&mut h, "labels", labels(l));
    }
    Yaml::Hash(h)
}

fn scrape_config(c: &ScrapeConfig) -> Yaml {
    let mut h = Hash::new();
    put(&mut h, "job_name", text(&c.job_name));
    put_duration(&mut h, "scrape_interval", c.scrape_interval);
    put_duration(&mut h, "scrape_timeout", c.scrape_timeout);
    put_str(&mut h, "max_scrape_size", &c.max_scrape_size);
    put_str(&mut h, "metrics_path", &c.metrics_path);
    put_true(&mut h, "honor_labels", c.honor_labels);
    put_true(&mut h, "honor_timestamps", c.honor_timestamps);
    put_str(&mut h, "scheme", &c.scheme);
    if !c.params.is_empty() {
        let params = c.params.iter().map(|(k, v)| (text(k), strings(v))).collect();
        put(&mut h, "params", Yaml::Hash(params));
    }
    c.http_client_config.to_yaml(&mut h);
    if let Some(u) = &c.proxy_url {
        put(&mut h, "proxy_url", text(u.to_string()));
    }
    put_relabel_configs(&mut h, "relabel_configs", &c.relabel_configs);
    put_relabel_configs(&mut h, "metric_relabel_configs", &c.metric_relabel_configs);
    put_int(&mut h, "sample_limit", c.sample_limit);
    put_int(&mut h, "label_limit", c.label_limit);
    if let Some(v) = c.enable_compression {
        put(&mut h, "enable_compression", plain(v));
    }
    for (kind, key) in SD_KEYS.iter().enumerate() {
        if *key == FILE_SD_BEFORE && !c.file_sd_configs.is_empty() {
            let items = c.file_sd_configs.iter().map(|f| {
                let mut h = Hash::new();
                put(&mut h, "files", strings(&f.files));
                Yaml::Hash(h)
            });
            put(&mut h, "file_sd_configs", Yaml::Array(items.collect()));
        }
        if *key == STATIC_BEFORE && !c.static_configs.is_empty() {
            put(&mut h, "static_configs", Yaml::Array(c.static_configs.iter().map(static_config).collect()));
        }
        if let Some(entries) = c.sd_configs.get(&kind) {
            put(&mut h, key, Yaml::Array(entries.iter().map(|e| e.to_yaml()).collect()));
        }
    }
    put_true(&mut h, "disable_compression", c.disable_compression);
    put_true(&mut h, "disable_keepalive", c.disable_keep_alive);
    put_true(&mut h, "stream_parse", c.stream_parse);
    put_duration(&mut h, "scrape_align_interval", c.scrape_align_interval);
    put_duration(&mut h, "scrape_offset", c.scrape_offset);
    if let Some(v) = c.series_limit {
        put(&mut h, "series_limit", plain(v));
    }
    if let Some(v) = c.no_stale_markers {
        put(&mut h, "no_stale_markers", plain(v));
    }
    c.proxy_client_config.to_yaml(&mut h);
    Yaml::Hash(h)
}

impl Config {
    /// The YAML form of the config with the given `scrape_configs`.
    pub(crate) fn marshal_with<'a>(&self, scrape_configs: impl Iterator<Item = &'a ScrapeConfig>) -> String {
        let mut h = Hash::new();
        let g = global(&self.global);
        if !g.is_empty() {
            put(&mut h, "global", Yaml::Hash(g));
        }
        let scs: Vec<Yaml> = scrape_configs.map(scrape_config).collect();
        if !scs.is_empty() {
            put(&mut h, "scrape_configs", Yaml::Array(scs));
        }
        if !self.scrape_config_files.is_empty() {
            put(&mut h, "scrape_config_files", strings(&self.scrape_config_files));
        }
        let mut v = Yaml::Hash(h);
        mask_secrets(&mut v, "");
        emit(&v)
    }

    pub(crate) fn marshal(&self) -> String {
        self.marshal_with(self.scrape_configs.iter().map(AsRef::as_ref))
    }
}
