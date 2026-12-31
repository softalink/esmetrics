//! `app/vmagent/prometheusimport`: `/api/v1/import/prometheus`.
use std::sync::Arc;

use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::{Request, error_logger};
use esm_protocol::prommetadata;
use esm_protocol::prompb::{Label, MetricMetadata, Sample};
use esm_protocol::protoparser::prometheus::{Metadata, Rows, stream};
use esm_protocol::protoparser::protoparserutil::get_timestamp;

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::{SeriesBuf, borrow_labels};

protocol_metrics!(METRICS, "prometheus", tenants, metadata);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let at = at.copied();
    let extra_labels = extra_labels(req)?;
    let default_timestamp = get_timestamp(req.query().get("timestamp"))?;
    let encoding = content_encoding(req);
    let err_logger = Arc::new(error_logger(req));
    stream::parse(
        &mut req.body,
        default_timestamp,
        &encoding,
        true,
        prommetadata::is_enabled(),
        move |rows, mms| insert_rows(at.as_ref(), rows, mms, &extra_labels),
        Some(err_logger),
    )
}

fn insert_rows(at: Option<&Token>, rows: &Rows<'_>, mms: &[Metadata<'_>], extra_labels: &[Label<'_>]) -> Result<()> {
    let samples: Vec<Sample> = rows.iter().map(|r| Sample { value: r.value, timestamp: r.timestamp }).collect();
    let mut buf = SeriesBuf::default();
    for (r, sample) in rows.iter().zip(&samples) {
        buf.labels.push(Label::new("__name__", r.metric));
        buf.labels.extend(r.tags.iter().map(|tag| Label::new(tag.key, tag.value)));
        buf.labels.extend(borrow_labels(extra_labels));
        buf.finish_series(std::slice::from_ref(sample));
    }
    let mms: Vec<MetricMetadata<'_>> = mms
        .iter()
        .map(|m| MetricMetadata {
            metric_type: m.metric_type,
            metric_family_name: m.metric.into(),
            help: (&*m.help).into(),
            // There is no unit in the Prometheus exposition format.
            ..MetricMetadata::default()
        })
        .collect();
    METRICS.push_with_metadata(at, &buf.timeseries(), &mms)
}
