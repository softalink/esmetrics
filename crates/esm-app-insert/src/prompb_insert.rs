//! The insertion of remote write messages, shared by the protocols which produce them.
use anyhow::{Context, Result};
use esm_protocol::prommetadata;
use esm_protocol::prompb::{Label, WriteRequest};

use crate::common::{At, InsertCtx, ProtocolMetrics, Target, write_metadata};
use crate::relabel::Relabeler;

pub(crate) fn insert_write_request(
    at: At,
    metrics: &ProtocolMetrics,
    wr: &WriteRequest<'_>,
    extra_labels: &[Label<'_>],
) -> Result<()> {
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    let mut rows_total = 0;
    for ts in wr.timeseries() {
        rows_total += ts.samples.len();
        ctx.labels.clear();
        for label in ts.labels {
            ctx.add_label(&label.name, &label.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series_with_original_names(ts.samples.iter().map(|s| (s.timestamp, s.value)))?;
    }
    ctx.finish(metrics, rows_total).context("cannot flush metric bufs")?;
    if prommetadata::is_enabled() {
        write_metadata(at, &wr.metadata)?;
        metrics.add_metadata(wr.metadata.len());
    }
    Ok(())
}
