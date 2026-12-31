//! `app/vmagent/vmimport`: `/api/v1/import`.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::vmimport::{Rows, stream};

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::{SeriesBuf, borrow_labels};

protocol_metrics!(METRICS, "vmimport", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let at = at.copied();
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, move |rows| insert_rows(at.as_ref(), rows, &extra_labels))
}

fn insert_rows(at: Option<&Token>, rows: &Rows<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
    let samples: Vec<Sample> = rows
        .iter()
        .flat_map(|r| r.values.iter().zip(r.timestamps).map(|(&value, &timestamp)| Sample { value, timestamp }))
        .collect();
    let mut tail = &samples[..];
    let mut buf = SeriesBuf::default();
    for r in rows.iter() {
        let samples;
        (samples, tail) = tail.split_at(r.values.len().min(r.timestamps.len()));
        buf.labels.extend(r.tags.iter().map(|tag| Label::new(&tag.key, &tag.value)));
        buf.labels.extend(borrow_labels(extra_labels));
        buf.finish_series(samples);
    }
    METRICS.push(at, &buf.timeseries())
}
