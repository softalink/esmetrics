//! `app/vminsert/prometheusimport`: `/api/v1/import/prometheus`.
use std::sync::Arc;

use anyhow::{Context, Result};
use vm_http::httpserver::{Request, get_quoted_remote_addr};
use vm_protocol::prommetadata;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::prometheus::{Metadata, Rows, stream};
use vm_protocol::protoparser::protoparserutil::get_timestamp;
use vm_runtime::gofmt::Quoted;
use vm_runtime::{errorf, redact};

use crate::common::{At, InsertCtx, Target, protocol_metrics, write_prom_metadata};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "prometheus", true);

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let default_timestamp = get_timestamp(req.query().get("timestamp"))?;
    let encoding = content_encoding(req);
    // `get_request_uri` would read a form body, which is the data here.
    let uri = masked_uri(&req.request_uri);
    let addr = get_quoted_remote_addr(req);
    let err_logger = Arc::new(move |s: &str| errorf!("uri: {}, remote address: {}: {}", uri, Quoted(&addr), s));
    stream::parse(
        &mut req.body,
        default_timestamp,
        &encoding,
        true,
        prommetadata::is_enabled(),
        move |rows, mms| insert_rows(at, rows, mms, &extra_labels),
        Some(err_logger),
    )
}

/// The request URI with secret query args hidden.
fn masked_uri(uri: &str) -> String {
    match uri.split_once('?') {
        Some((path, query)) => format!("{path}?{}", redact::query_values(query, redact::is_secret_name)),
        None => uri.to_owned(),
    }
}

fn insert_rows(at: At, rows: &Rows<'_>, mms: &[Metadata<'_>], extra_labels: &[Label<'_>]) -> Result<()> {
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    for r in rows.iter() {
        ctx.labels.clear();
        ctx.add_label("", r.metric);
        for tag in r.tags {
            ctx.add_label(tag.key, tag.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series([(r.timestamp, r.value)])?;
    }
    ctx.finish(&METRICS, rows.len()).context("cannot flush metric bufs")?;
    if prommetadata::is_enabled() {
        write_prom_metadata(at, mms)?;
        METRICS.add_metadata(mms.len());
    }
    Ok(())
}
