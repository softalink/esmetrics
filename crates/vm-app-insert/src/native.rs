//! `app/vminsert/native`: `/api/v1/import/native`.
use anyhow::Result;
use vm_http::httpserver::Request;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::native::stream::{self, Block, BlockError};
use vm_storage::storage::native_block::NativeBlock;
use vm_storage::storage::time::TimeRange;

use crate::common::{At, InsertCtx, Target, protocol_metrics};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

protocol_metrics!(METRICS, "native");

pub(crate) fn insert_handler(at: At, req: &mut Request) -> Result<()> {
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, move |block| insert_block(at, block, &extra_labels))
}

/// Returns the number of rows in the block.
fn insert_block(at: At, block: Block<'_>, extra_labels: &[Label<'_>]) -> Result<usize, BlockError> {
    let tr = TimeRange { min_timestamp: block.time_range.min_timestamp, max_timestamp: block.time_range.max_timestamp };
    let d = NativeBlock::decode(block.metric_name, block.data, tr).map_err(BlockError::Parse)?;
    // The metrics are updated before inserting, since relabeling can drop the rows.
    let rows = d.values.len();
    METRICS.add_block(at, rows);

    let target = Target::current();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&target, &relabel, at);
    let has_relabeling = relabel.has_relabeling();
    ctx.add_label("", &d.metric_name.metric_group);
    for tag in &d.metric_name.tags {
        ctx.add_label(&tag.key, &tag.value);
    }
    for label in extra_labels {
        ctx.add_label(&label.name, &label.value);
    }
    if !ctx.try_prepare_labels(has_relabeling) {
        return Ok(rows);
    }
    ctx.write_series(d.timestamps.iter().copied().zip(d.values.iter().copied()))
        .and_then(|()| ctx.finish_block(&METRICS))
        .map_err(BlockError::Process)?;
    Ok(rows)
}
