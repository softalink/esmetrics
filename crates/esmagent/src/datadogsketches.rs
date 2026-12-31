//! `app/vmagent/datadogsketches`: DataDog `POST /api/beta/sketches`.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::datadogsketches::{Metric, Sketch, stream};
use esm_protocol::protoparser::datadogutil::split_tag_bytes;

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::{SeriesBuf, borrow_labels};

protocol_metrics!(METRICS, "datadogsketches", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, |sketches| insert_rows(at, sketches, &extra_labels))
}

fn insert_rows(at: Option<&Token>, sketches: &[Sketch], extra_labels: &[Label<'_>]) -> Result<()> {
    let samples = |m: &Metric| m.points.iter().map(|p| Sample { value: p.value, timestamp: p.timestamp }).collect();
    let metrics: Vec<(&Sketch, Metric, Vec<Sample>)> = sketches
        .iter()
        .flat_map(|sketch| sketch.to_summary().into_iter().map(move |m| (sketch, m)))
        .map(|(sketch, m)| {
            let samples = samples(&m);
            (sketch, m, samples)
        })
        .collect();
    let mut buf = SeriesBuf::default();
    for (sketch, m, samples) in &metrics {
        buf.labels.push(Label::new("__name__", &m.name));
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10557
        buf.labels.push(Label::new("host", &sketch.host));
        buf.labels.extend(m.labels.iter().map(|l| Label::new(l.name, l.value)));
        for tag in &sketch.tags {
            let (name, value) = split_tag_bytes(tag);
            buf.labels.push(Label::new(name, value));
        }
        buf.labels.extend(borrow_labels(extra_labels));
        buf.finish_series(samples);
    }
    METRICS.push(at, &buf.timeseries())
}
