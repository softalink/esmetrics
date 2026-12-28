//! The blocks of `/api/v1/export/native`, which contain no tenant. Go decodes them in `lib/protoparser/native/stream`.
use anyhow::{Context, Result, bail};

use super::block::Block;
use super::metric_name::MetricName;
use super::time::TimeRange;

/// The samples of a series.
#[derive(Default)]
pub struct NativeBlock {
    pub metric_name: MetricName,
    pub timestamps: Vec<i64>,
    pub values: Vec<f64>,
}

impl NativeBlock {
    /// Decodes a marshaled metric name and a portable block, leaving the samples in `tr`.
    pub fn decode(metric_name: &[u8], data: &[u8], tr: TimeRange) -> Result<Self> {
        let mut d = Self::default();
        d.metric_name
            .unmarshal_without_tenant(metric_name)
            .with_context(|| format!("cannot unmarshal metricName from {} bytes", metric_name.len()))?;
        let mut block = Block::default();
        let tail = block
            .unmarshal_portable(data)
            .with_context(|| format!("cannot unmarshal native block from {} bytes", data.len()))?;
        if !tail.is_empty() {
            bail!(
                "unexpected non-empty tail left after unmarshaling native block from {} bytes; len(tail)={} bytes",
                data.len(),
                tail.len()
            );
        }
        block.append_rows_with_time_range_filter(&mut d.timestamps, &mut d.values, tr);
        Ok(d)
    }
}
