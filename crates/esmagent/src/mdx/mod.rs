//! `lib/mdx`: the filter of the metrics exposed by VictoriaMetrics services.
mod tracker;

use esm_protocol::prompb::{Label, TimeSeries};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{fatalf, flag};

use crate::series::{SeriesBuf, borrow_labels};
use tracker::InstanceTracker;

flag!(VM_LABEL: String, "mdx.label", String::new(),
    "Optional label value in the form 'name=value' used to identify VictoriaMetrics metrics for MDX. \
     Metrics containing the specified label are forwarded to `-remoteWrite.url` endpoints configured with `-remoteWrite.mdx.enable=true`.");

const VM_APP_LABEL_NAME: &str = "victoriametrics_app";
const VM_APP_LABEL_VALUE: &str = "true";

/// Keeps the series of VictoriaMetrics services, that is the ones
/// - named `vm_app_version`,
/// - with the label `victoriametrics_app="true"`,
/// - with the label set by `-mdx.label`,
/// - from an instance which had such a series during the last hour.
///
/// Instances are told apart by the labels `job`, `instance`, `vm_account_id` and `vm_project_id`.
/// Series without a `job` or an `instance` are dropped.
pub struct Filter {
    tracker: InstanceTracker,
    /// The name and the value of `-mdx.label`.
    label: Option<(Vec<u8>, Vec<u8>)>,
}

/// What the filter needs to know about a series.
#[derive(Default)]
struct SeriesInfo<'a> {
    has_vm_app_label: bool,
    has_vm_app_version_name: bool,
    has_filter_label: bool,
    drop: bool,
    /// The values of `job`, `instance`, `vm_account_id` and `vm_project_id`.
    key: [&'a [u8]; 4],
}

impl<'a> SeriesInfo<'a> {
    fn new(labels: &'a [Label<'_>], filter_label: Option<&(Vec<u8>, Vec<u8>)>) -> Self {
        let mut info = Self::default();
        // The last of the labels with the same name wins.
        for l in labels {
            let (name, value) = (&*l.name, &*l.value);
            match name {
                b"job" => info.key[0] = value,
                b"instance" => info.key[1] = value,
                b"vm_account_id" => info.key[2] = value,
                b"vm_project_id" => info.key[3] = value,
                b"__name__" => match value {
                    b"vm_app_version" => info.has_vm_app_version_name = true,
                    // vmestimator exposes estimates for the data of the user next to its own metrics.
                    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11501
                    b"cardinality_estimate" | b"cardinality_churn_ratio" => info.drop = true,
                    _ => {}
                },
                _ if name == VM_APP_LABEL_NAME.as_bytes() => {
                    info.has_vm_app_label |= value == VM_APP_LABEL_VALUE.as_bytes();
                }
                _ => {}
            }
            info.has_filter_label |= filter_label.is_some_and(|(n, v)| n == name && v == value);
        }
        info
    }

    /// Writes the key of the instance to `dst`. Returns false if the series has none.
    fn write_key(&self, dst: &mut Vec<u8>) -> bool {
        dst.clear();
        if self.key[0].is_empty() || self.key[1].is_empty() {
            return false;
        }
        for part in self.key {
            dst.extend_from_slice(&(part.len() as u64).to_le_bytes());
            dst.extend_from_slice(part);
        }
        true
    }
}

fn parse_label(s: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    if s.is_empty() {
        return None;
    }
    let Some((name, value)) = s.split_once('=') else {
        fatalf!("missing '=' in `-mdx.label`. It must contain label in the form `name=value`; got {}", Quoted(s));
    };
    if name.is_empty() || value.is_empty() {
        fatalf!(
            "label name and value cannot be empty in `-mdx.label`. It must contain label in the form `name=value`; got {}",
            Quoted(s)
        );
    }
    Some((name.into(), value.into()))
}

impl Filter {
    /// Creates a filter for `-mdx.label`.
    #[allow(clippy::new_without_default)] // It starts a thread.
    pub fn new() -> Self {
        Self::with_label(VM_LABEL.get())
    }

    fn with_label(label: &str) -> Self {
        Self { tracker: InstanceTracker::new(), label: parse_label(label) }
    }

    /// Returns the number of the tracked instances.
    pub fn vm_instances_count(&self) -> usize {
        self.tracker.len()
    }

    /// Forgets the instances without series during the last hour. This is done once per minute.
    #[doc(hidden)]
    pub fn clean_stale(&self) {
        self.tracker.clean_stale();
    }

    /// Returns the series of VictoriaMetrics services, with the label `victoriametrics_app="true"`.
    pub fn filter<'a>(&self, tss: &[TimeSeries<'a, 'a>]) -> SeriesBuf<'a> {
        let mut dst = SeriesBuf::for_series(tss, 1);
        let mut key = Vec::new();
        for ts in tss {
            let info = SeriesInfo::new(ts.labels, self.label.as_ref());
            if !info.write_key(&mut key) || info.drop {
                continue;
            }
            let is_vm_app = info.has_vm_app_label || info.has_filter_label || info.has_vm_app_version_name;
            if !self.tracker.touch(&key) {
                if !is_vm_app {
                    continue;
                }
                self.tracker.register(&key);
            }
            dst.labels.extend(borrow_labels(ts.labels));
            if !info.has_vm_app_label {
                // The last label wins, so this also overrides a label with another value.
                dst.labels.push(Label::new(VM_APP_LABEL_NAME, VM_APP_LABEL_VALUE));
            }
            dst.finish_series(ts.samples);
        }
        dst
    }
}

#[cfg(test)]
mod tests;
