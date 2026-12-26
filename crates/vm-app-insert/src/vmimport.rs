//! `app/vminsert/vmimport`: `/api/v1/import`.
use anyhow::Result;
use vm_http::httpserver::Request;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::vmimport::{Rows, stream};

use crate::common::{InsertCtx, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "vmimport");

pub(crate) fn insert_handler(req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, move |rows| insert_rows(rows, &extra_labels))
}

fn insert_rows(rows: &Rows<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
    let vms = vm_app_storage::storage();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&vms, &relabel);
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
    METRICS.add_rows(rows_total);
    ctx.finish()
}
