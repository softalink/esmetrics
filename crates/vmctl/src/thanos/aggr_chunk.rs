//! The chunks of downsampled blocks, which hold a chunk for each kind of aggregate.
use std::fmt;

use anyhow::{Result, bail};

use crate::tsdb::chunkenc::ChunkIter;

/// The encoding of [`aggregate`] chunks. Thanos has chosen it to prevent collisions with the ones of Prometheus.
pub const CHUNK_ENC_AGGR: u8 = 0xff;

/// The kind of an aggregate, in the order of the chunks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AggrType {
    Count,
    Sum,
    Min,
    Max,
    Counter,
}

impl AggrType {
    pub const ALL: [AggrType; 5] = [AggrType::Count, AggrType::Sum, AggrType::Min, AggrType::Max, AggrType::Counter];

    pub fn parse(s: &str) -> Result<AggrType> {
        match AggrType::ALL.into_iter().find(|t| t.to_string() == s) {
            Some(t) => Ok(t),
            None => bail!("unknown aggregate type: {s:?}"),
        }
    }
}

impl fmt::Display for AggrType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AggrType::Count => "count",
            AggrType::Sum => "sum",
            AggrType::Min => "min",
            AggrType::Max => "max",
            AggrType::Counter => "counter",
        })
    }
}

fn read_uvarint(data: &[u8]) -> Option<(u64, &[u8])> {
    let mut x = 0u64;
    for (i, &b) in data.iter().enumerate().take(10) {
        if i == 9 && b > 1 {
            return None;
        }
        x |= u64::from(b & 0x7f) << (7 * i);
        if b < 0x80 {
            return Some((x, &data[i + 1..]));
        }
    }
    None
}

/// The samples of the given aggregate. There are none if the chunk doesn't have it.
///
/// Every aggregate is stored as the length of its data, its encoding and its data. The length is zero for a missing one.
pub fn aggregate(mut data: &[u8], aggr_type: AggrType) -> Result<ChunkIter<'_>> {
    for t in AggrType::ALL {
        let Some((len, rest)) = read_uvarint(data) else { bail!("invalid size: failed to read uvarint") };
        data = rest;
        if len == 0 {
            if t == aggr_type {
                break;
            }
            continue;
        }
        let end = usize::try_from(len).ok().and_then(|len| len.checked_add(1));
        let Some((chunk, rest)) = end.and_then(|end| data.split_at_checked(end)) else {
            bail!("invalid size: not enough bytes");
        };
        if t == aggr_type {
            return ChunkIter::new(chunk[0], &chunk[1..]);
        }
        data = rest;
    }
    Ok(ChunkIter::Empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_aggregates() {
        // The aggregates have no samples, but different encodings.
        let data = [2, 1, 0, 0, 0, 3, 2, 0, 0, 0, 1, 9, 0];
        assert!(matches!(aggregate(&data, AggrType::Count).unwrap(), ChunkIter::Xor(_)));
        assert!(matches!(aggregate(&data, AggrType::Sum).unwrap(), ChunkIter::Empty));
        assert!(matches!(aggregate(&data, AggrType::Min).unwrap(), ChunkIter::Histogram(_)));
        let err = |data, t| aggregate(data, t).err().unwrap().to_string();
        assert_eq!(err(&data, AggrType::Max), "invalid chunk encoding \"<unknown>\"");
        assert_eq!(err(&data, AggrType::Counter), "invalid size: failed to read uvarint");
        assert_eq!(err(&[5, 1, 0], AggrType::Count), "invalid size: not enough bytes");
        assert_eq!(err(&[0xff; 12], AggrType::Count), "invalid size: failed to read uvarint");
        let huge = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1, 1];
        assert_eq!(err(&huge, AggrType::Count), "invalid size: not enough bytes");
    }

    #[test]
    fn parses_names() {
        for t in AggrType::ALL {
            assert_eq!(AggrType::parse(&t.to_string()).unwrap(), t);
        }
        assert_eq!(AggrType::parse("avg").unwrap_err().to_string(), "unknown aggregate type: \"avg\"");
    }
}
