//! `app/vminsert/prompush`: the data scraped by `-promscrape.config`.
use esm_protocol::prommetadata;
use esm_protocol::prompb::{TimeSeries, WriteRequest};
use esm_runtime::errorf;

use crate::common::{At, InsertCtx, Target, protocol_metrics, write_metadata};
use crate::relabel::Relabeler;

protocol_metrics!(METRICS, "promscrape", true);

const MAX_ROWS_PER_BLOCK: usize = 10000;

/// Pushes `wr` to the storage. It is the push function of promscrape.
pub fn push(wr: &WriteRequest<'_>) {
    let mut tss = wr.timeseries().peekable();
    // Big requests are processed in smaller blocks to limit memory usage.
    let mut block = Vec::new();
    while tss.peek().is_some() {
        block.clear();
        let mut samples_count = 0;
        for ts in tss.by_ref() {
            samples_count += ts.samples.len();
            block.push(ts);
            if samples_count > MAX_ROWS_PER_BLOCK {
                break;
            }
        }
        push_block(&block);
    }
    if prommetadata::is_enabled() {
        match write_metadata(At {}, &wr.metadata) {
            Ok(()) => METRICS.add_metadata(wr.metadata.len()),
            Err(e) => errorf!("cannot write promscrape metrics metadata to storage: {:#}", e),
        }
    }
}

fn push_block(tss: &[TimeSeries<'_, '_>]) {
    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, At {});
    let has_relabeling = relabel.has_relabeling();
    let mut rows_total = 0;
    for ts in tss {
        rows_total += ts.samples.len();
        ctx.labels.clear();
        for label in ts.labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        if let Err(e) = ctx.write_series(ts.samples.iter().map(|s| (s.timestamp, s.value))) {
            errorf!("cannot write promscrape data to storage: {:#}", e);
            return;
        }
    }
    if let Err(e) = ctx.finish(&METRICS, rows_total) {
        errorf!("cannot flush promscrape data to storage: {:#}", e);
    }
}
