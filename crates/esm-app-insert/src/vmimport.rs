//! `app/vminsert/vmimport`: `/api/v1/import`.
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::vmimport::{Rows, stream};

use crate::common::{At, InsertCtx, Target, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "vmimport");

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, move |rows| insert_rows(at, rows, &extra_labels))
}

fn insert_rows(at: At, rows: &Rows<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    let mut rows_total = 0;
    for r in rows.iter() {
        rows_total += r.values.len();
        ctx.labels.clear();
        for tag in r.tags {
            ctx.add_label(&tag.key, &tag.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series(r.timestamps.iter().copied().zip(r.values.iter().copied()))?;
    }
    ctx.finish(&METRICS, rows_total)
}
