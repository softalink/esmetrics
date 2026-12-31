//! `app/vminsert/datadogsketches`: DataDog `POST /api/beta/sketches`.
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::datadogsketches::{Sketch, stream};
use esm_protocol::protoparser::datadogutil::split_tag_bytes;

use crate::common::{At, InsertCtx, Target, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "datadogsketches");

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, |sketches| insert_rows(at, sketches, &extra_labels))
}

fn insert_rows(at: At, sketches: &[Sketch], extra_labels: &[Label<'_>]) -> Result<()> {
    // The series are made from the sketches, so they have to outlive the context.
    let summaries: Vec<_> = sketches.iter().map(|s| (s, s.to_summary())).collect();
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    let mut rows_total = 0;
    for (sketch, metrics) in &summaries {
        for m in metrics {
            ctx.labels.clear();
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10557
            ctx.add_label("host", &sketch.host);
            ctx.add_label("", &m.name);
            for label in &m.labels {
                ctx.add_label(label.name, label.value);
            }
            for tag in &sketch.tags {
                let (name, value) = split_tag_bytes(tag);
                ctx.add_label(name, value);
            }
            for label in extra_labels {
                ctx.add_label(&label.name, &label.value);
            }
            if !ctx.try_prepare_labels(has_relabeling) {
                continue;
            }
            ctx.write_series(m.points.iter().map(|p| (p.timestamp, p.value)))?;
            rows_total += m.points.len();
        }
    }
    ctx.finish(&METRICS, rows_total)
}
