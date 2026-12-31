//! `app/vmagent/datadogv2`: DataDog `POST /api/v2/series`.
//!
//! See <https://docs.datadoghq.com/api/latest/metrics/#submit-metrics>
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::datadogutil::split_tag_bytes;
use esm_protocol::protoparser::datadogv2::{Point, Series, stream};

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::{SeriesBuf, borrow_labels};

protocol_metrics!(METRICS, "datadogv2", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let content_type = req.header("Content-Type").to_owned();
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, &content_type, |series| insert_rows(at, series, &extra_labels))
}

fn insert_rows(at: Option<&Token>, series: &[Series], extra_labels: &[Label<'_>]) -> Result<()> {
    let sample = |p: &Point| Sample { value: p.value, timestamp: p.timestamp.wrapping_mul(1000) };
    let samples: Vec<Vec<Sample>> = series.iter().map(|ss| ss.points.iter().map(sample).collect()).collect();
    let mut buf = SeriesBuf::default();
    for (ss, samples) in series.iter().zip(&samples) {
        buf.labels.push(Label::new("__name__", &ss.metric));
        buf.labels.extend(ss.resources.iter().map(|rs| Label::new(&rs.r#type, &rs.name)));
        if !ss.source_type_name.is_empty() {
            buf.labels.push(Label::new("source_type_name", &ss.source_type_name));
        }
        for tag in &ss.tags {
            let (name, value) = split_tag_bytes(tag);
            buf.labels.push(Label::new(if name == b"host" { &b"exported_host"[..] } else { name }, value));
        }
        buf.labels.extend(borrow_labels(extra_labels));
        buf.finish_series(samples);
    }
    METRICS.push(at, &buf.timeseries())
}
