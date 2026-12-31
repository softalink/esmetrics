//! The insertion shared by the protocols with one sample per row.
use anyhow::Result;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::rows::Rows;

use super::{At, InsertCtx, ProtocolMetrics, Target};
use crate::relabel::Relabeler;

/// Inserts the rows of the protocols with one sample per row: graphite, OpenTSDB and CSV.
pub(crate) fn insert_rows(
    at: At,
    metrics: &ProtocolMetrics,
    rows: &Rows<'_>,
    extra_labels: &[Label<'_>],
) -> Result<()> {
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    for r in rows.iter() {
        ctx.labels.clear();
        ctx.add_label("", r.metric);
        for tag in r.tags {
            ctx.add_label(&tag.name, &tag.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series([(r.timestamp, r.value)])?;
    }
    ctx.finish(metrics, rows.len())
}
