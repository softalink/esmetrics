//! Building the pushed series from parsed rows.
use std::borrow::Cow;
use std::sync::LazyLock;

use esm_encoding::decimal::STALE_NAN;
use esm_protocol::prompb::{Label, MetricMetadata, Sample, WriteRequest};
use esm_protocol::promrelabel::finalize_labels;
use esm_protocol::protoparser::prometheus::{Metadata, Row};
use esm_util::bytesutil::FastStringTransformer;
use xxhash_rust::xxh64::Xxh64;

use super::{METRICS, ScrapeWork, Target};
use crate::flags::NORMALIZE_LE_AND_QUANTILE_LABELS;

/// The label count of a series exceeds `label_limit`.
#[derive(Debug)]
pub(crate) struct LabelLimitExceeded;

impl std::fmt::Display for LabelLimitExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("label_limit exceeded")
    }
}

impl std::error::Error for LabelLimitExceeded {}

/// The series of one push. The labels borrow from the response and the target config.
#[derive(Default)]
pub(crate) struct WriteRequestCtx<'a> {
    write_request: WriteRequest<'a>,
    /// The labels of the series being built.
    labels: Vec<Label<'a>>,
    series: usize,
    /// Every sample is a stale marker.
    stale: bool,
}

/// What `up` and the `scrape_*` metrics report about one scrape.
#[derive(Default)]
pub(crate) struct AutoMetrics {
    pub up: bool,
    pub scrape_duration_seconds: f64,
    pub scrape_response_size: usize,
    pub samples_scraped: usize,
    pub samples_post_relabeling: usize,
    pub series_added: usize,
    pub series_limit_samples_dropped: usize,
}

pub(crate) fn is_auto_metric(s: &[u8]) -> bool {
    matches!(
        s,
        b"up"
            | b"scrape_duration_seconds"
            | b"scrape_response_size_bytes"
            | b"scrape_samples_limit"
            | b"scrape_samples_post_metric_relabeling"
            | b"scrape_samples_scraped"
            | b"scrape_series_added"
            | b"scrape_series_current"
            | b"scrape_series_limit_samples_dropped"
            | b"scrape_series_limit"
            | b"scrape_labels_limit"
            | b"scrape_timeout_seconds"
    )
}

/// Formats `le` and `quantile` values as Prometheus 3 does.
pub(crate) fn float_label_value_normalizer() -> &'static FastStringTransformer {
    static NORMALIZER: LazyLock<FastStringTransformer> = LazyLock::new(|| {
        FastStringTransformer::new(|s: &str| {
            let Ok(f) = s.parse::<f64>() else { return s.to_owned() };
            // `strconv.ParseFloat` rejects out of range numbers.
            if f.is_infinite() && !s.to_ascii_lowercase().contains("inf") {
                return s.to_owned();
            }
            match () {
                () if f == 1.0 => "1.0".to_owned(),
                () if f == 0.0 => "0.0".to_owned(),
                () if f == -1.0 => "-1.0".to_owned(),
                () if f.is_nan() => "NaN".to_owned(),
                () if f.is_infinite() => if f > 0.0 { "+Inf" } else { "-Inf" }.to_owned(),
                () => {
                    let mut b = esm_runtime::gofmt::format_g(f);
                    if !b.contains(['e', '.']) {
                        b.push_str(".0");
                    }
                    b
                }
            }
        })
    });
    &NORMALIZER
}

fn label_index(labels: &[Label], name: &[u8]) -> Option<usize> {
    labels.iter().position(|l| *l.name == *name)
}

/// Adds `extra` to `dst[offset..]`, handling duplicates like Prometheus does.
pub(crate) fn append_extra_labels<'a>(
    dst: &mut Vec<Label<'a>>,
    extra: &'a [Label<'static>],
    offset: usize,
    honor_labels: bool,
) {
    let borrowed = |l: &'a Label<'static>| Label { name: Cow::Borrowed(&*l.name), value: Cow::Borrowed(&*l.value) };
    if dst.len() == offset {
        dst.extend(extra.iter().map(borrowed));
        return;
    }
    let end = dst.len();
    for label in extra {
        let Some(prev) = label_index(&dst[offset..end], &label.name) else {
            dst.push(borrowed(label));
            continue;
        };
        if honor_labels {
            continue;
        }
        // The scraped label is renamed to `exported_<name>`, see
        // https://prometheus.io/docs/prometheus/latest/configuration/configuration/#scrape_config
        let mut exported = b"exported_".to_vec();
        exported.extend_from_slice(&label.name);
        if let Some(i) = label_index(&dst[offset..end], &exported) {
            let mut twice = b"exported_".to_vec();
            twice.extend_from_slice(&exported);
            dst[offset + i].name = Cow::Owned(twice);
        }
        dst[offset + prev].name = Cow::Owned(exported);
        dst.push(borrowed(label));
    }
}

impl<'a> WriteRequestCtx<'a> {
    pub(crate) fn stale() -> Self {
        Self { stale: true, ..Self::default() }
    }

    pub(crate) fn write_request(&self) -> &WriteRequest<'a> {
        &self.write_request
    }

    pub(crate) fn series_count(&self) -> usize {
        self.series
    }

    pub(crate) fn reset(&mut self) {
        self.write_request.reset();
        self.series = 0;
    }

    pub(crate) fn count_stale_samples(&self) {
        METRICS.stale_samples_created.add(self.series as u64);
    }

    pub(crate) fn add_metadata(&mut self, metadata: &[Metadata<'a>]) {
        if metadata.is_empty() {
            return;
        }
        self.write_request.metadata.clear();
        self.write_request.metadata.extend(metadata.iter().map(|m| MetricMetadata {
            metric_family_name: Cow::Borrowed(m.metric),
            metric_type: m.metric_type,
            help: m.help.clone(),
            ..MetricMetadata::default()
        }));
    }

    /// Adds `r`, at `timestamp` unless the target honors the timestamps of the response.
    /// `need_relabel` is false for the automatically generated metrics.
    pub(crate) fn add_row(
        &mut self,
        cfg: &'a ScrapeWork,
        r: &Row<'_, 'a>,
        timestamp: i64,
        need_relabel: bool,
    ) -> Result<(), LabelLimitExceeded> {
        // A scraped metric without labels which clashes with a generated one gets the
        // `exported_` prefix, unless `honor_labels` asks to keep it.
        let metric = if need_relabel && !cfg.honor_labels && r.tags.is_empty() && is_auto_metric(r.metric) {
            let mut name = b"exported_".to_vec();
            name.extend_from_slice(r.metric);
            Cow::Owned(name)
        } else {
            Cow::Borrowed(r.metric)
        };
        let labels = &mut self.labels;
        labels.clear();
        labels.push(Label { name: Cow::Borrowed(b"__name__"), value: metric });
        labels.extend(r.tags.iter().map(|t| Label { name: Cow::Borrowed(t.key), value: Cow::Borrowed(t.value) }));
        append_extra_labels(labels, &cfg.labels.labels, 0, cfg.honor_labels);
        if *NORMALIZE_LE_AND_QUANTILE_LABELS.get() {
            for l in labels.iter_mut() {
                if (*l.name == *b"le" || *l.name == *b"quantile")
                    && let Ok(v) = std::str::from_utf8(&l.value)
                {
                    let normalized = float_label_value_normalizer().transform(v);
                    if *normalized != *v {
                        l.value = Cow::Owned(normalized.as_bytes().to_vec());
                    }
                }
            }
        }
        if need_relabel {
            cfg.metric_relabel_configs.apply(labels, 0);
        }
        finalize_labels(labels);
        if labels.is_empty() {
            return Ok(());
        }
        // Like in Prometheus, the external labels are added after the relabeling.
        if let Some(external) = &cfg.external_labels {
            append_extra_labels(labels, &external.labels, 0, cfg.honor_labels);
        }
        if cfg.label_limit > 0 && labels.len() as i64 > cfg.label_limit {
            return Err(LabelLimitExceeded);
        }
        let timestamp = if !cfg.honor_timestamps || r.timestamp == 0 { timestamp } else { r.timestamp };
        let value = if self.stale { STALE_NAN } else { r.value };
        self.write_request.push_series(labels, &[Sample { value, timestamp }]);
        self.series += 1;
        Ok(())
    }

    /// Enforces `series_limit`; returns the number of dropped series.
    pub(crate) fn apply_series_limit(&mut self, target: &Target) -> usize {
        let Some(limiter) = target.series_limiter() else { return 0 };
        let mut kept = WriteRequest::default();
        let mut dropped = 0;
        self.series = 0;
        for ts in self.write_request.timeseries() {
            // Collisions only make `scrape_series_added` less accurate.
            let mut h = Xxh64::new(0);
            for l in ts.labels {
                h.update(&l.name);
                h.update(b"=");
                h.update(&l.value);
            }
            if limiter.add(h.digest()) {
                kept.push_series(ts.labels, ts.samples);
                self.series += 1;
            } else {
                dropped += 1;
            }
        }
        kept.metadata = std::mem::take(&mut self.write_request.metadata);
        self.write_request = kept;
        if dropped > 0 {
            target.series_limit_exceeded.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        dropped
    }

    /// Adds `up` and the `scrape_*` metrics:
    /// <https://docs.victoriametrics.com/victoriametrics/vmagent/#automatically-generated-metrics>.
    pub(crate) fn add_auto_metrics(&mut self, target: &'a Target, am: &AutoMetrics, timestamp: i64) {
        let cfg = &*target.config;
        let mut add = |metric: &'static [u8], value: f64| {
            let row = Row { metric, tags: &[], value, timestamp };
            if let Err(e) = self.add_row(cfg, &row, timestamp, false) {
                target.log_error(&format!("cannot add auto metrics: {e}"));
                return false;
            }
            true
        };
        let limiter = target.series_limiter();
        let metrics: [(&[u8], Option<f64>); 12] = [
            (b"scrape_duration_seconds", Some(am.scrape_duration_seconds)),
            (b"scrape_response_size_bytes", Some(am.scrape_response_size as f64)),
            (b"scrape_samples_limit", (cfg.sample_limit > 0).then_some(cfg.sample_limit as f64)),
            (b"scrape_samples_post_metric_relabeling", Some(am.samples_post_relabeling as f64)),
            (b"scrape_samples_scraped", Some(am.samples_scraped as f64)),
            (b"scrape_series_added", Some(am.series_added as f64)),
            (b"scrape_series_current", limiter.map(|l| l.current_items() as f64)),
            (b"scrape_series_limit_samples_dropped", limiter.map(|_| am.series_limit_samples_dropped as f64)),
            (b"scrape_series_limit", limiter.map(|l| l.max_items() as f64)),
            (b"scrape_labels_limit", (cfg.label_limit > 0).then_some(cfg.label_limit as f64)),
            (b"scrape_timeout_seconds", Some(cfg.scrape_timeout.as_secs_f64())),
            (b"up", Some(f64::from(u8::from(am.up)))),
        ];
        for (metric, value) in metrics {
            if let Some(value) = value
                && !add(metric, value)
            {
                break;
            }
        }
    }
}
