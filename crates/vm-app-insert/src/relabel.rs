//! `app/vminsert/relabel`: relabeling of all the ingested series.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use parking_lot::RwLock;
use vm_protocol::prompb::Label;
use vm_protocol::promrelabel::{self, ParsedConfigs};
use vm_runtime::gofmt::Quoted;
use vm_runtime::metrics::{Counter, get_or_create_counter, get_or_create_gauge};
use vm_runtime::{counter, errorf, fatalf, flag, infof, procutil, redact};
use vm_util::fasttime;

flag!(RELABEL_CONFIG: String, "relabelConfig", String::new(),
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

fn load_config() -> Result<Option<Arc<ParsedConfigs>>> {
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

/// Loads `-relabelConfig` and reloads it on SIGHUP.
pub fn init() {
    // Registered before the first load, so a signal arriving during it isn't lost.
    let sighup = procutil::new_sighup_chan();
    let pcs = match load_config() {
        Ok(pcs) => pcs,
        Err(e) => fatalf!("cannot load relabelConfig: {:#}", e),
    };
    if RELABEL_CONFIG.get().is_empty() {
        return;
    }
    let reloads = get_or_create_counter("vm_relabel_config_reloads_total");
    let reload_errors = get_or_create_counter("vm_relabel_config_reloads_errors_total");
    let success = Arc::new(AtomicBool::new(false));
    let gauge_value = Arc::clone(&success);
    get_or_create_gauge("vm_relabel_config_last_reload_successful", move || {
        f64::from(u8::from(gauge_value.load(Ordering::Relaxed)))
    });
    let timestamp: Arc<Counter> = get_or_create_counter("vm_relabel_config_last_reload_success_timestamp_seconds");

    *CONFIGS.write() = pcs;
    success.store(true, Ordering::Relaxed);
    timestamp.set(fasttime::unix_timestamp());

    let reloader = std::thread::Builder::new().name("relabel-reload".to_owned()).spawn(move || {
        let shown = redact::url(RELABEL_CONFIG.get()).into_owned();
        for _ in sighup {
            reloads.inc();
            infof!("received SIGHUP; reloading -relabelConfig={}...", Quoted(&shown));
            match load_config() {
                Ok(pcs) => {
                    *CONFIGS.write() = pcs;
                    success.store(true, Ordering::Relaxed);
                    timestamp.set(fasttime::unix_timestamp());
                    infof!("successfully reloaded -relabelConfig={}", Quoted(&shown));
                }
                Err(e) => {
                    reload_errors.inc();
                    success.store(false, Ordering::Relaxed);
                    errorf!("cannot load the updated relabelConfig: {:#}; preserving the previous config", e);
                }
            }
        }
    });
    if let Err(e) = reloader {
        fatalf!("cannot start the reloader of -relabelConfig: {}", e);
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
