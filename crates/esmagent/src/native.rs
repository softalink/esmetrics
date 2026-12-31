//! `app/vmagent/native`: `/api/v1/import/native`.
use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::native::stream::{self, Block, BlockError};
use esm_storage::storage::native_block::NativeBlock;
use esm_storage::storage::time::TimeRange;

use crate::common::{content_encoding, extra_labels, protocol_metrics, push};
use crate::series::{SeriesBuf, borrow_labels};

protocol_metrics!(METRICS, "native", tenants);

pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let at = at.copied();
    let extra_labels = extra_labels(req)?;
    let encoding = content_encoding(req);
    stream::parse(&mut req.body, &encoding, move |block| insert_block(at.as_ref(), &block, &extra_labels))
}

/// Returns the number of rows in the block.
fn insert_block(at: Option<&Token>, block: &Block<'_>, extra_labels: &[Label<'_>]) -> Result<usize, BlockError> {
    let tr = TimeRange { min_timestamp: block.time_range.min_timestamp, max_timestamp: block.time_range.max_timestamp };
    let d = NativeBlock::decode(block.metric_name, block.data, tr).map_err(BlockError::Parse)?;
    // The metrics are updated before inserting, since relabeling can drop the rows.
    let rows = d.values.len();
    METRICS.add_rows(at, rows);

    let samples: Vec<Sample> =
        d.values.iter().zip(&d.timestamps).map(|(&value, &timestamp)| Sample { value, timestamp }).collect();
    let mut buf = SeriesBuf::default();
    buf.labels.push(Label::new("__name__", &d.metric_name.metric_group));
    buf.labels.extend(d.metric_name.tags.iter().map(|tag| Label::new(&tag.key, &tag.value)));
    buf.labels.extend(borrow_labels(extra_labels));
    buf.finish_series(&samples);
    push(at, &buf.timeseries(), &[]).map_err(BlockError::Process)?;
    Ok(rows)
}
