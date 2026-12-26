//! `app/vminsert/zabbixconnector`: `POST /zabbixconnector/api/v1/history`.
use anyhow::Result;
use vm_http::httpserver::Request;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::zabbixconnector::{Rows, stream};

use crate::common::{InsertCtx, protocol_metrics, sort_labels_if_needed};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "zabbixconnector");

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
    for r in rows.iter() {
        ctx.labels.clear();
        for tag in r.tags {
            ctx.add_label(&tag.key, &tag.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if has_relabeling {
            ctx.apply_relabeling();
        }
        // Skip metrics without labels.
        if ctx.labels.is_empty() {
            continue;
        }
        sort_labels_if_needed(&mut ctx.labels);
        ctx.write_series([(r.timestamp, r.value)])?;
    }
    METRICS.add_rows(rows.len());
    ctx.finish()
}
