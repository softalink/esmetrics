//! `app/vminsert/newrelic`: NewRelic `POST /infra/v2/metrics/events/bulk`.
use anyhow::Result;
use vm_http::httpserver::Request;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::newrelic::{Row, stream};

use crate::common::{InsertCtx, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "newrelic");

pub(crate) fn insert_handler(req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, |rows| insert_rows(rows, &extra_labels))
}

fn insert_rows(rows: &[Row], extra_labels: &[Label<'_>]) -> Result<()> {
    let vms = vm_app_storage::storage();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&vms, &relabel);
    let has_relabeling = relabel.has_relabeling();
    let mut samples_count = 0;
    for r in rows {
        samples_count += r.samples.len();
        for s in &r.samples {
            ctx.labels.clear();
            ctx.add_label("", &s.name);
            for tag in &r.tags {
                ctx.add_label(&tag.key, &tag.value);
            }
            for label in extra_labels {
                ctx.add_label(&label.name, &label.value);
            }
            if !ctx.try_prepare_labels(has_relabeling) {
                continue;
            }
            ctx.write_series([(r.timestamp, s.value)])?;
        }
    }
    METRICS.add_rows(samples_count);
    ctx.finish()
}
