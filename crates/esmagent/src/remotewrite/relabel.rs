//! `relabel.go`: the labels added to series, and relabeling.
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use esm_protocol::goyaml;
use esm_protocol::prompb::{Label, TimeSeries};
use esm_protocol::promrelabel::{self, ParsedConfigs};
use esm_runtime::flagutil::ArrayString;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{self, Counter, Gauge};
use esm_runtime::{errorf, fatalf, flag, infof, redact};
use esm_util::fasttime;

use super::flags::REMOTE_WRITE_URLS;
use super::shown_remote_write_url;
use crate::series::{SeriesBuf, borrow_labels};

flag!(UNPARSED_LABELS_GLOBAL: ArrayString, "remoteWrite.label", ArrayString::default(),
    "Optional label in the form 'name=value' to add to all the metrics before sending them to all -remoteWrite.url.");
flag!(RELABEL_CONFIG_PATH_GLOBAL: String, "remoteWrite.relabelConfig", String::new(),
    "Optional path to file with relabeling configs, which are applied to all the metrics before sending them to -remoteWrite.url. See also -remoteWrite.urlRelabelConfig. The path can point either to local file or to http url. See https://docs.victoriametrics.com/victoriametrics/relabeling/");
flag!(RELABEL_CONFIG_PATHS: ArrayString, "remoteWrite.urlRelabelConfig", ArrayString::default(),
    "Optional path to relabel configs for the corresponding -remoteWrite.url. See also -remoteWrite.relabelConfig. The path can point either to local file or to http url. See https://docs.victoriametrics.com/victoriametrics/relabeling/");
flag!(USE_PROM_COMPATIBLE_NAMING: bool, "usePromCompatibleNaming", false,
    "Whether to replace characters unsupported by Prometheus with underscores in the ingested metric names and label names. For example, foo.bar{a.b='c'} is transformed into foo_bar{a_b='c'} during data ingestion if this flag is set. See https://prometheus.io/docs/concepts/data_model/#metric-names-and-labels");

/// The parsed relabeling rules, and their source for the status pages.
#[derive(Default)]
pub(super) struct RelabelConfigs {
    pub global: Option<ParsedConfigs>,
    /// The rules for each `-remoteWrite.url`.
    pub per_url: Vec<Option<ParsedConfigs>>,
    global_data: Vec<u8>,
    per_url_data: Vec<goyaml::Value>,
}

/// Loads the rules at `path`.
fn load(path: &str) -> Result<(ParsedConfigs, Vec<u8>)> {
    // The loader quotes the path, which may hold credentials.
    promrelabel::load_relabel_configs(path)
        .map_err(|e| anyhow!("{}", format!("{e:#}").replace(path, &redact::url(path))))
}

impl RelabelConfigs {
    /// Loads the files at `-remoteWrite.relabelConfig` and `-remoteWrite.urlRelabelConfig`.
    pub fn load() -> Result<Self> {
        Self::load_from(RELABEL_CONFIG_PATH_GLOBAL.get(), RELABEL_CONFIG_PATHS.get(), REMOTE_WRITE_URLS.get().len())
    }

    fn load_from(global_path: &str, paths: &[String], urls_count: usize) -> Result<Self> {
        let mut rcs = Self::default();
        if !global_path.is_empty() {
            let (pcs, data) = load(global_path).with_context(|| {
                format!("cannot load -remoteWrite.relabelConfig={}", Quoted(&redact::url(global_path)))
            })?;
            rcs.global = Some(pcs);
            rcs.global_data = data;
        }
        if paths.len() > urls_count {
            bail!(
                "too many -remoteWrite.urlRelabelConfig args: {}; it mustn't exceed the number of -remoteWrite.url args: {urls_count}",
                paths.len()
            );
        }
        for path in paths {
            if path.is_empty() {
                rcs.per_url.push(None);
                rcs.per_url_data.push(goyaml::Value::Null);
                continue;
            }
            let (pcs, data) = load(path).with_context(|| {
                format!("cannot load relabel configs from -remoteWrite.urlRelabelConfig={}", Quoted(&redact::url(path)))
            })?;
            rcs.per_url.push(Some(pcs));
            rcs.per_url_data.push(goyaml::Value::parse(&data).unwrap_or(goyaml::Value::Null));
        }
        rcs.per_url.resize_with(urls_count, || None);
        rcs.per_url_data.resize(urls_count, goyaml::Value::Null);
        Ok(rcs)
    }

    /// The rules for the `-remoteWrite.url` at `idx`.
    pub fn for_url(&self, idx: usize) -> Option<&ParsedConfigs> {
        self.per_url.get(idx)?.as_ref().filter(|pcs| !pcs.is_empty())
    }

    /// The contents of `-remoteWrite.relabelConfig`.
    pub fn global_data(&self) -> &[u8] {
        &self.global_data
    }

    /// The contents of `-remoteWrite.urlRelabelConfig` for each `-remoteWrite.url`.
    pub fn url_data(&self) -> Vec<String> {
        let to_yaml = |v: &goyaml::Value| if *v == goyaml::Value::Null { String::new() } else { v.to_yaml() };
        self.per_url_data.iter().map(to_yaml).collect()
    }

    /// The YAML document with the contents of `-remoteWrite.urlRelabelConfig` and the URLs.
    pub fn url_data_document(&self) -> String {
        let items = self.per_url_data.iter().enumerate().map(|(i, data)| {
            goyaml::Value::Map(vec![
                ("url".to_owned(), goyaml::Value::string(&shown_remote_write_url(i))),
                ("relabel_config".to_owned(), data.clone()),
            ])
        });
        goyaml::Value::Seq(items.collect()).to_yaml()
    }
}

/// Checks `-remoteWrite.relabelConfig` and `-remoteWrite.urlRelabelConfig`.
pub fn check_relabel_configs() -> Result<()> {
    RelabelConfigs::load().map(drop)
}

/// Whether `-usePromCompatibleNaming` is set.
pub(super) fn use_prom_compatible_naming() -> bool {
    *USE_PROM_COMPATIBLE_NAMING.get()
}

/// The metrics about reloading of the rules.
struct ReloadMetrics {
    reloads: Arc<Counter>,
    errors: Arc<Counter>,
    success: Arc<Gauge>,
    timestamp: Arc<Counter>,
}

impl ReloadMetrics {
    fn succeeded(&self) {
        self.success.set(1.0);
        self.timestamp.set(fasttime::unix_timestamp());
    }
}

/// Reloads the rules.
pub(super) struct Reloader(Option<ReloadMetrics>);

impl Reloader {
    /// Call it once the rules are loaded.
    pub fn new() -> Self {
        let is_set = !RELABEL_CONFIG_PATH_GLOBAL.get().is_empty() || !RELABEL_CONFIG_PATHS.get().is_empty();
        Self(is_set.then(|| {
            let metrics = ReloadMetrics {
                reloads: metrics::get_or_create_counter("vmagent_relabel_config_reloads_total"),
                errors: metrics::get_or_create_counter("vmagent_relabel_config_reloads_errors_total"),
                success: metrics::default_set().new_settable_gauge("vmagent_relabel_config_last_reload_successful"),
                timestamp: metrics::get_or_create_counter(
                    "vmagent_relabel_config_last_reload_success_timestamp_seconds",
                ),
            };
            metrics.succeeded();
            metrics
        }))
    }

    /// Returns the new rules, or `None` if the previous ones must be kept.
    pub fn reload(&self) -> Option<RelabelConfigs> {
        let metrics = self.0.as_ref()?;
        metrics.reloads.inc();
        infof!("reloading relabel configs pointed by -remoteWrite.relabelConfig and -remoteWrite.urlRelabelConfig");
        match RelabelConfigs::load() {
            Ok(rcs) => {
                metrics.succeeded();
                infof!("successfully reloaded relabel configs");
                Some(rcs)
            }
            Err(e) => {
                metrics.errors.inc();
                metrics.success.set(0.0);
                errorf!("cannot reload relabel configs; preserving the previous configs; error: {:#}", e);
                None
            }
        }
    }
}

/// The labels at `-remoteWrite.label`.
pub(super) fn labels_global() -> Vec<Label<'static>> {
    let parse = |s: &String| {
        let Some((name, value)) = s.split_once('=') else {
            fatalf!(
                "missing '=' in `-remoteWrite.label`. It must contain label in the form `name=value`; got {}",
                Quoted(s)
            );
        };
        Label::owned(name, value)
    };
    UNPARSED_LABELS_GLOBAL.get().iter().filter(|s| !s.is_empty()).map(parse).collect()
}

/// Applies `pcs`, and replaces the characters unsupported by Prometheus if `prom_compatible_naming`.
/// Series without labels left are dropped.
pub(super) fn apply_relabeling<'a>(
    tss: &[TimeSeries<'a, 'a>],
    pcs: Option<&'a ParsedConfigs>,
    prom_compatible_naming: bool,
) -> SeriesBuf<'a> {
    let mut dst = SeriesBuf::for_series(tss, 0);
    let mut labels: Vec<Label<'a>> = Vec::new();
    for ts in tss {
        labels.clear();
        labels.extend(borrow_labels(ts.labels));
        match pcs {
            Some(pcs) => pcs.apply(&mut labels, 0),
            None => labels.retain(|l| !l.name.is_empty() && !l.value.is_empty()),
        }
        promrelabel::finalize_labels(&mut labels);
        if labels.is_empty() {
            continue;
        }
        if prom_compatible_naming {
            promrelabel::fix_prom_compatible_naming(&mut labels);
        }
        dst.labels.append(&mut labels);
        dst.finish_series(ts.samples);
    }
    dst
}

/// Adds `extra_labels`, which override the labels with the same names.
pub(super) fn append_extra_labels<'a>(tss: &[TimeSeries<'a, 'a>], extra_labels: &'a [Label<'a>]) -> SeriesBuf<'a> {
    let mut dst = SeriesBuf::for_series(tss, extra_labels.len());
    for ts in tss {
        dst.labels.extend(borrow_labels(ts.labels));
        for extra in borrow_labels(extra_labels) {
            match dst.pending_labels().iter_mut().find(|l| l.name == extra.name) {
                Some(label) => label.value = extra.value,
                None => dst.labels.push(extra),
            }
        }
        dst.finish_series(ts.samples);
    }
    dst
}

/// The decimal ids of a tenant.
pub(super) struct TenantIds {
    pub account_id: String,
    pub project_id: String,
}

/// Sets the labels `vm_account_id` and `vm_project_id`.
pub(super) fn tenant_to_labels<'a>(tss: &[TimeSeries<'a, 'a>], ids: &'a TenantIds) -> SeriesBuf<'a> {
    let mut dst = SeriesBuf::for_series(tss, 2);
    for ts in tss {
        let is_tenant_label = |l: &Label<'_>| matches!(&*l.name, b"vm_account_id" | b"vm_project_id");
        dst.labels.extend(borrow_labels(ts.labels).filter(|l| !is_tenant_label(l)));
        dst.labels.push(Label::new("vm_account_id", &ids.account_id));
        dst.labels.push(Label::new("vm_project_id", &ids.project_id));
        dst.finish_series(ts.samples);
    }
    dst
}

#[cfg(test)]
mod tests {
    use esm_protocol::promutil::Labels;

    use super::*;

    fn parse_labels(data: &str) -> Vec<Label<'static>> {
        Labels::must_from_string(data).labels
    }

    fn check(got: &SeriesBuf<'_>, want: &str) {
        let want = parse_labels(want);
        assert_eq!(got.timeseries(), [TimeSeries { labels: &want, samples: &[] }]);
    }

    #[test]
    fn apply_relabeling() {
        let f = |pcs: Option<&ParsedConfigs>, prom_compatible_naming: bool, input: &str, want: &str| {
            let labels = parse_labels(input);
            let tss = [TimeSeries { labels: &labels, samples: &[] }];
            check(&super::apply_relabeling(&tss, pcs, prom_compatible_naming), want);
        };
        f(None, false, "up", "up");

        let pcs = promrelabel::parse_relabel_configs_data(
            br#"
- target_label: "foo"
  replacement: "aaa"
- action: labeldrop
  regex: "env.*"
"#,
        )
        .unwrap();
        f(Some(&pcs), false, r#"up{foo="baz", env="prod"}"#, r#"up{foo="aaa"}"#);

        f(None, true, "foo.bar", "foo_bar");
    }

    #[test]
    fn append_extra_labels() {
        let f = |extra_labels: &[(&str, &str)], input: &str, want: &str| {
            let extra_labels: Vec<_> = extra_labels.iter().map(|&(name, value)| Label::new(name, value)).collect();
            let labels = parse_labels(input);
            let tss = [TimeSeries { labels: &labels, samples: &[] }];
            check(&super::append_extra_labels(&tss, &extra_labels), want);
        };
        f(&[], "up", "up");
        f(&[("foo", "bar")], "up", r#"up{foo="bar"}"#);
        f(&[("foo", "bar")], r#"up{foo="baz"}"#, r#"up{foo="bar"}"#);
        f(&[("baz", "qux")], r#"up{foo="baz"}"#, r#"up{foo="baz",baz="qux"}"#);
        // -usePromCompatibleNaming doesn't apply to the extra labels. The function has no access to it.
        f(&[("foo.bar", "baz")], "up", r#"up{foo.bar="baz"}"#);
    }

    #[test]
    fn tenant_to_labels() {
        let labels = parse_labels(r#"up{vm_account_id="7",a="b"}"#);
        let tss = [TimeSeries { labels: &labels, samples: &[] }];
        let ids = TenantIds { account_id: "12".to_owned(), project_id: "0".to_owned() };
        check(&super::tenant_to_labels(&tss, &ids), r#"up{a="b",vm_account_id="12",vm_project_id="0"}"#);
    }

    #[test]
    fn load_errors_hide_credentials() {
        let path = "http://user:qwerty@127.0.0.1:1/relabel.yml";
        for (global, per_url) in [(path, vec![]), ("", vec![path.to_owned()])] {
            let Err(e) = RelabelConfigs::load_from(global, &per_url, 1) else { panic!("expecting an error") };
            let e = format!("{e:#}");
            assert!(e.contains("127.0.0.1:1/relabel.yml") && !e.contains("qwerty"), "{e}");
        }
        assert!(RelabelConfigs::load_from("", &[String::new(), String::new()], 1).is_err());
    }
}
