//! `app/vmagent/datadogv1`: DataDog `POST /api/v1/series`.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::datadogutil::split_tag;
use esm_protocol::protoparser::datadogv1::{Series, stream};

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::{SeriesBuf, borrow_labels};

protocol_metrics!(METRICS, "datadogv1", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, |series| insert_rows(at, series, &extra_labels))
}

fn insert_rows(at: Option<&Token>, series: &[Series], extra_labels: &[Label<'_>]) -> Result<()> {
    let samples: Vec<Vec<Sample>> = series
        .iter()
        .map(|ss| ss.points.iter().map(|p| Sample { value: p.value(), timestamp: p.timestamp() }).collect())
        .collect();
    let mut buf = SeriesBuf::default();
    for (ss, samples) in series.iter().zip(&samples) {
        buf.labels.push(Label::new("__name__", &ss.metric));
        if !ss.host.is_empty() {
            buf.labels.push(Label::new("host", &ss.host));
        }
        if !ss.device.is_empty() {
            buf.labels.push(Label::new("device", &ss.device));
        }
        for tag in &ss.tags {
            let (name, value) = split_tag(tag);
            buf.labels.push(Label::new(if name == "host" { "exported_host" } else { name }, value));
        }
        buf.labels.extend(borrow_labels(extra_labels));
        buf.finish_series(samples);
    }
    METRICS.push(at, &buf.timeseries())
}
