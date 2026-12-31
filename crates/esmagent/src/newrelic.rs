//! `app/vmagent/newrelic`: NewRelic `POST /infra/v2/metrics/events/bulk`.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::newrelic::{Row, stream};

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::SeriesBuf;

protocol_metrics!(METRICS, "newrelic", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    // Go's vmagent parses the extra labels too, but never adds them to the series of this protocol.
    extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, |rows| insert_rows(at, rows))
}

fn insert_rows(at: Option<&Token>, rows: &[Row]) -> Result<()> {
    let samples: Vec<Sample> =
        rows.iter().flat_map(|r| r.samples.iter().map(|s| Sample { value: s.value, timestamp: r.timestamp })).collect();
    let mut buf = SeriesBuf::default();
    let named = rows.iter().flat_map(|r| r.samples.iter().map(move |s| (r, &s.name)));
    for ((r, name), sample) in named.zip(&samples) {
        buf.labels.push(Label::new("__name__", name));
        buf.labels.extend(r.tags.iter().map(|tag| Label::new(&tag.key, &tag.value)));
        buf.finish_series(std::slice::from_ref(sample));
    }
    METRICS.push(at, &buf.timeseries())
}
