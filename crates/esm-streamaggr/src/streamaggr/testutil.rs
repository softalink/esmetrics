//! Test helpers: `prometheus.MustParsePromMetrics` and the formatting of series.
use esm_protocol::prompb::{Label, Sample, TimeSeries};
use esm_protocol::promrelabel::labels_to_string;
use esm_protocol::protoparser::prometheus::Rows;

/// A series owning its labels and samples.
#[derive(Clone, Debug, Default)]
pub struct Series {
    pub labels: Vec<Label<'static>>,
    pub samples: Vec<Sample>,
}

pub fn must_parse_prom_metrics(s: &str, offset_msecs: i64) -> Vec<Series> {
    let mut scratch = Vec::new();
    let mut rows = Rows::default();
    rows.unmarshal_with_err_logger(
        s.as_bytes(),
        &mut scratch,
        Some(&|msg: &str| panic!("unexpected error when parsing Prometheus metrics: {msg}")),
    );
    rows.iter()
        .map(|row| {
            let mut labels = vec![Label::owned("__name__", row.metric)];
            labels.extend(row.tags.iter().map(|t| Label::owned(t.key, t.value)));
            Series { labels, samples: vec![Sample { value: row.value, timestamp: row.timestamp + offset_msecs }] }
        })
        .collect()
}

pub fn views(tss: &[Series]) -> Vec<TimeSeries<'_, 'static>> {
    tss.iter().map(|ts| TimeSeries { labels: &ts.labels, samples: &ts.samples }).collect()
}

pub fn append_cloned(dst: &mut Vec<Series>, src: &[TimeSeries<'_, '_>]) {
    dst.extend(src.iter().map(|ts| Series {
        labels: ts.labels.iter().map(|l| Label::owned(&*l.name, &*l.value)).collect(),
        samples: ts.samples.to_vec(),
    }));
}

pub fn series_to_string(tss: &[Series]) -> String {
    let mut sorted: Vec<(String, &Series)> = tss.iter().map(|ts| (labels_to_string(&ts.labels), ts)).collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    sorted
        .iter()
        .map(|(labels, ts)| {
            assert_eq!(ts.samples.len(), 1, "unexpected number of samples for {labels}");
            format!("{labels} {}\n", esm_runtime::gofmt::format_g(ts.samples[0].value))
        })
        .collect()
}

/// One periodic cleanup of the labels compressor, shared by all the aggregators of the process.
pub fn cleanup_labels() {
    super::cleanup::cleanup_labels();
}
