use super::Rows;
use crate::prompb::{Label, Sample};

/// The labels and samples of one series, owned.
pub type OwnedSeries = (Vec<Label<'static>>, Vec<Sample>);

/// Parses metrics in the Prometheus text format, adding `offset_msecs` to every timestamp.
///
/// For tests only: it panics on invalid lines.
pub fn must_parse_prom_metrics(s: &str, offset_msecs: i64) -> Vec<OwnedSeries> {
    let mut rows = Rows::default();
    let mut scratch = Vec::new();
    rows.unmarshal_with_err_logger(
        s.as_bytes(),
        &mut scratch,
        Some(&|s| panic!("unexpected error when parsing Prometheus metrics: {s}")),
    );
    rows.iter()
        .map(|row| {
            let mut labels = vec![Label::owned("__name__", row.metric)];
            labels.extend(row.tags.iter().map(|t| Label::owned(t.key, t.value)));
            let samples = vec![Sample { value: row.value, timestamp: row.timestamp + offset_msecs }];
            (labels, samples)
        })
        .collect()
}
