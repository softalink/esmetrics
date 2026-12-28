//! The metadata which Thanos adds to `meta.json`.
use std::fmt;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

/// The resolution of downsampled data in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolutionLevel(pub i64);

/// Not downsampled.
pub const RESOLUTION_RAW: ResolutionLevel = ResolutionLevel(0);
const RESOLUTION_5M: ResolutionLevel = ResolutionLevel(300_000);
const RESOLUTION_1H: ResolutionLevel = ResolutionLevel(3_600_000);

impl fmt::Display for ResolutionLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match *self {
            RESOLUTION_RAW => "raw",
            RESOLUTION_5M => "5m",
            RESOLUTION_1H => "1h",
            _ => "unknown",
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct BlockMeta {
    thanos: Option<ThanosMeta>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ThanosMeta {
    downsample: Option<Downsample>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Downsample {
    resolution: i64,
}

/// Reads the resolution of the block from its `meta.json`.
pub fn read_resolution(meta_path: &Path) -> Result<ResolutionLevel> {
    let data = std::fs::read(meta_path).with_context(|| format!("open {}", meta_path.display()))?;
    let meta: BlockMeta = serde_json::from_slice(&data)?;
    let downsample = meta.thanos.and_then(|t| t.downsample).unwrap_or_default();
    Ok(ResolutionLevel(downsample.resolution))
}
