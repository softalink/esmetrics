//! `app/vminsert/zabbixconnector`: `POST /zabbixconnector/api/v1/history`.
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::zabbixconnector::{Rows, stream};

use crate::common::{At, InsertCtx, Target, protocol_metrics, sort_labels_if_needed};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "zabbixconnector");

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
    ctx.finish(&METRICS, rows.len())
}
