//! `app/vminsert/native`: `/api/v1/import/native`.
use anyhow::{Context, Result, anyhow};
use vm_http::httpserver::Request;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::native::stream::{self, Block, BlockError};
use vm_storage::storage::block::Block as StorageBlock;
use vm_storage::storage::metric_name::MetricName;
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

/// The decoded block.
#[derive(Default)]
struct Decoded {
    metric_name: MetricName,
    timestamps: Vec<i64>,
    values: Vec<f64>,
}

fn decode(block: &Block<'_>) -> Result<Decoded> {
    let mut d = Decoded::default();
    d.metric_name
        .unmarshal_without_tenant(block.metric_name)
        .with_context(|| format!("cannot unmarshal metricName from {} bytes", block.metric_name.len()))?;
    let mut tmp = StorageBlock::default();
    let tail = tmp
        .unmarshal_portable(block.data)
        .with_context(|| format!("cannot unmarshal native block from {} bytes", block.data.len()))?;
    if !tail.is_empty() {
        return Err(anyhow!(
            "unexpected non-empty tail left after unmarshaling native block from {} bytes; len(tail)={} bytes",
            block.data.len(),
            tail.len()
        ));
    }
    let tr = TimeRange { min_timestamp: block.time_range.min_timestamp, max_timestamp: block.time_range.max_timestamp };
    tmp.append_rows_with_time_range_filter(&mut d.timestamps, &mut d.values, tr);
    Ok(d)
}

/// Returns the number of rows in the block.
fn insert_block(at: At, block: Block<'_>, extra_labels: &[Label<'_>]) -> Result<usize, BlockError> {
    let d = decode(&block).map_err(BlockError::Parse)?;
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
