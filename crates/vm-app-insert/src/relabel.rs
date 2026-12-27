//! `app/vminsert/relabel`: relabeling of all the ingested series.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use parking_lot::RwLock;
use vm_protocol::prompb::Label;
use vm_protocol::promrelabel::{self, ParsedConfigs};
use vm_runtime::gofmt::Quoted;
use vm_runtime::metrics::{Counter, get_or_create_counter, get_or_create_gauge};
use vm_runtime::{counter, errorf, fatalf, flag, redact};
use vm_util::fasttime;

flag!(pub(crate) RELABEL_CONFIG: String, "relabelConfig", String::new(),
    "Optional path to a file with relabeling rules, which are applied to all the ingested metrics. \
     The path can point either to local file or to http url. \
     See https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#relabeling for details. The config is reloaded on SIGHUP signal");
flag!(USE_PROM_COMPATIBLE_NAMING: bool, "usePromCompatibleNaming", false,
    "Whether to replace characters unsupported by Prometheus with underscores \
     in the ingested metric names and label names. For example, foo.bar{a.b='c'} is transformed into foo_bar{a_b='c'} during data ingestion if this flag is set. \
     See https://prometheus.io/docs/concepts/data_model/#metric-names-and-labels");

counter!(METRICS_DROPPED, "vm_relabel_metrics_dropped_total");

static CONFIGS: RwLock<Option<Arc<ParsedConfigs>>> = RwLock::new(None);

/// The relabeling rules in force for one batch of series.
pub struct Relabeler {
    pcs: Option<Arc<ParsedConfigs>>,
    prom_compatible_naming: bool,
}

impl Relabeler {
    /// The current `-relabelConfig` and `-usePromCompatibleNaming`.
    pub fn load() -> Self {
        Self::new(CONFIGS.read().clone(), *USE_PROM_COMPATIBLE_NAMING.get())
    }

    pub(crate) fn new(pcs: Option<Arc<ParsedConfigs>>, prom_compatible_naming: bool) -> Self {
        Self { pcs: pcs.filter(|pcs| !pcs.is_empty()), prom_compatible_naming }
    }

    /// Whether [`Self::apply`] changes anything.
    pub fn has_relabeling(&self) -> bool {
        self.pcs.is_some() || self.prom_compatible_naming
    }

    /// Relabels `labels` in place. The metric name has an empty label name before and after.
    pub fn apply<'a>(&'a self, labels: &mut Vec<Label<'a>>) {
        if !self.has_relabeling() {
            return;
        }
        for label in labels.iter_mut() {
            if label.name.is_empty() {
                label.name = b"__name__".as_slice().into();
            }
        }
        if self.prom_compatible_naming {
            sanitize(labels);
        }
        if let Some(pcs) = &self.pcs {
            pcs.apply(labels, 0);
            promrelabel::finalize_labels(labels);
            if labels.is_empty() {
                METRICS_DROPPED.inc();
            }
        }
        for label in labels.iter_mut() {
            if label.name.as_ref() == b"__name__" {
                label.name = Default::default();
            }
        }
    }
}

/// Replaces the characters unsupported by Prometheus in metric and label names.
fn sanitize(labels: &mut [Label<'_>]) {
    let is_valid =
        |s: &[u8], colon: bool| s.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || (colon && c == b':'));
    for label in labels {
        if label.name.as_ref() == b"__name__" {
            if !is_valid(&label.value, true) {
                let value = promrelabel::sanitize_metric_name(&String::from_utf8_lossy(&label.value));
                label.value = value.into_bytes().into();
            }
        } else if !is_valid(&label.name, false) {
            let name = promrelabel::sanitize_label_name(&String::from_utf8_lossy(&label.name));
            label.name = name.into_bytes().into();
        }
    }
}

pub(crate) fn load_config() -> Result<Option<Arc<ParsedConfigs>>> {
    let path = RELABEL_CONFIG.get();
    if path.is_empty() {
        return Ok(None);
    }
    let shown = redact::url(path);
    match promrelabel::load_relabel_configs(path) {
        Ok((pcs, _)) => Ok(Some(Arc::new(pcs))),
        // The loader quotes the path, which may hold credentials.
        Err(e) => Err(anyhow::anyhow!("{}", format!("{e:#}").replace(path.as_str(), &shown)))
            .with_context(|| format!("error when reading -relabelConfig={}", Quoted(&shown))),
    }
}

/// Checks the config at `-relabelConfig`.
pub fn check_relabel_config() -> Result<()> {
    load_config().map(drop)
}

/// The metrics about reloading `-relabelConfig`. They exist only if the flag is set.
pub(crate) struct ReloadMetrics {
    pub(crate) reloads: Arc<Counter>,
    errors: Arc<Counter>,
    success: Arc<AtomicBool>,
    timestamp: Arc<Counter>,
}

impl ReloadMetrics {
    pub(crate) fn register() -> Self {
        let success = Arc::new(AtomicBool::new(false));
        let gauge_value = Arc::clone(&success);
        get_or_create_gauge("vm_relabel_config_last_reload_successful", move || {
            f64::from(u8::from(gauge_value.load(Ordering::Relaxed)))
        });
        Self {
            reloads: get_or_create_counter("vm_relabel_config_reloads_total"),
            errors: get_or_create_counter("vm_relabel_config_reloads_errors_total"),
            success,
            timestamp: get_or_create_counter("vm_relabel_config_last_reload_success_timestamp_seconds"),
        }
    }

    pub(crate) fn set_success(&self) {
        self.success.store(true, Ordering::Relaxed);
    }

    /// Puts the loaded config in force.
    pub(crate) fn apply(&self, pcs: Option<Arc<ParsedConfigs>>) {
        *CONFIGS.write() = pcs;
        self.set_success();
        self.timestamp.set(fasttime::unix_timestamp());
    }

    pub(crate) fn failed(&self, err: &anyhow::Error) {
        self.errors.inc();
        self.success.store(false, Ordering::Relaxed);
        errorf!("cannot load the updated relabelConfig: {:#}; preserving the previous config", err);
    }
}

/// The path at `-relabelConfig` as shown in messages, without credentials.
pub(crate) fn shown_path() -> String {
    redact::url(RELABEL_CONFIG.get()).into_owned()
}

/// Loads the config at start.
pub(crate) fn must_load_config() -> Option<Arc<ParsedConfigs>> {
    match load_config() {
        Ok(pcs) => pcs,
        Err(e) => fatalf!("cannot load relabelConfig: {:#}", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels_string(labels: &[Label<'_>]) -> String {
        let pair =
            |l: &Label<'_>| format!("{}={}", String::from_utf8_lossy(&l.name), String::from_utf8_lossy(&l.value));
        labels.iter().map(pair).collect::<Vec<_>>().join(",")
    }

    #[test]
    fn apply() {
        let rules =
            b"- action: drop\n  source_labels: [__name__]\n  regex: gone\n- target_label: added\n  replacement: v\n";
        let pcs = promrelabel::parse_relabel_configs_data(rules).unwrap();
        let relabeler = Relabeler::new(Some(Arc::new(pcs)), true);
        assert!(relabeler.has_relabeling());
        let f = |name: &'static str, want: &str| {
            let mut labels = vec![Label::new("", name), Label::new("a.b", "c.d")];
            relabeler.apply(&mut labels);
            assert_eq!(labels_string(&labels), want, "{name}");
        };
        // The name keeps its empty label name, and unsupported characters are replaced.
        f("foo.bar:x", "=foo_bar:x,a_b=c.d,added=v");
        f("gone", "");

        assert!(!Relabeler::new(None, false).has_relabeling());
    }
}
