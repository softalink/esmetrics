//! `app/vmstorage/promremotewrite`: Prometheus remote write.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_http::tenantmetrics::CounterMap;
use esm_protocol::prommetadata;
use esm_protocol::prompb::{Label, WriteRequest};
use esm_protocol::protoparser::promremotewrite::stream;
use esm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};
use esm_runtime::counter;
use esm_runtime::metrics::{Histogram, get_or_create_histogram};

use crate::common::InsertCtx;
use crate::esstorage::VMStorage;

counter!(ROWS_INSERTED, r#"vm_rows_inserted_total{type="promremotewrite"}"#);
counter!(METADATA_INSERTED, r#"vm_metadata_rows_inserted_total{type="promremotewrite"}"#);
static ROWS_TENANT_INSERTED: CounterMap = CounterMap::new(r#"vm_tenant_inserted_rows_total{type="promremotewrite"}"#);
static ROWS_PER_INSERT: LazyLock<Arc<Histogram>> =
    LazyLock::new(|| get_or_create_histogram(r#"vm_rows_per_insert{type="promremotewrite"}"#));

/// Processes a remote write request for the tenant `at`, or for the tenants given by its labels if it is `None`.
pub fn insert_handler(vms: &VMStorage, at: Option<Token>, req: &mut Request) -> Result<()> {
    let (_, args) = parse_request_uri(&req.request_uri);
    let extra_labels = get_extra_labels(&req.url.path, &args)?;
    let is_vm_remote_write = req.header("Content-Encoding") == "zstd";
    stream::parse(&mut req.body, is_vm_remote_write, |wr| insert_rows(vms, at, wr, &extra_labels))
}

fn insert_rows(vms: &VMStorage, at: Option<Token>, wr: &WriteRequest<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
    let mut ctx = InsertCtx::new(vms);
    let mut rows_total = 0;
    let mut per_tenant_rows: HashMap<Token, u64> = HashMap::new();
    for ts in wr.timeseries() {
        rows_total += ts.samples.len();
        ctx.labels.clear();
        for label in ts.labels.iter().chain(extra_labels) {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels() {
            continue;
        }
        let at = ctx.local_auth_token(at);
        ctx.write_series(at, ts.samples.iter().map(|s| (s.timestamp, s.value)))?;
        *per_tenant_rows.entry(at).or_default() += ts.samples.len() as u64;
    }
    ROWS_INSERTED.add(rows_total as u64);
    ROWS_TENANT_INSERTED.multi_add(per_tenant_rows.iter().map(|(at, n)| (at, *n)));
    ROWS_PER_INSERT.update(rows_total as f64);

    ctx.flush_bufs().context("cannot flush metric bufs")?;
    if prommetadata::is_enabled() {
        ctx.write_metadata(at, &wr.metadata)?;
        METADATA_INSERTED.add(wr.metadata.len() as u64);
    }
    Ok(())
}
