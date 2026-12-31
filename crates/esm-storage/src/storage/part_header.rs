//! Metadata of a part.
use std::io;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use esm_fs::fs;
use esm_runtime::panicf;
use esm_util::timeutil;
use serde::{Deserialize, Serialize};

use super::filenames::METADATA_FILENAME;
use super::time::from_user_readable_timestamp;

/// The header of a part, which is stored in `metadata.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct PartHeader {
    /// The number of rows in the part.
    pub rows_count: u64,
    /// The number of blocks in the part.
    pub blocks_count: u64,
    /// The minimum timestamp in the part.
    pub min_timestamp: i64,
    /// The maximum timestamp in the part.
    pub max_timestamp: i64,
    /// The minimal dedup interval in milliseconds among all the blocks in the part.
    pub min_dedup_interval: i64,
}

impl Default for PartHeader {
    fn default() -> Self {
        Self { rows_count: 0, blocks_count: 0, min_timestamp: i64::MAX, max_timestamp: i64::MIN, min_dedup_interval: 0 }
    }
}

impl std::fmt::Display for PartHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "partHeader{{rowsCount={},blocksCount={},minTimestamp={},maxTimestamp={}}}",
            self.rows_count, self.blocks_count, self.min_timestamp, self.max_timestamp
        )
    }
}

fn read_min_dedup_interval(part_path: &Path) -> Result<i64> {
    let path = part_path.join("min_dedup_interval");
    let data = match std::fs::read_to_string(&path) {
        Ok(data) => data,
        // The minimum dedup interval may not exist for old parts.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e).with_context(|| format!("cannot read {path:?}")),
    };
    let nanos = timeutil::parse_duration(&data)
        .with_context(|| format!("cannot parse minimum dedup interval {data:?} at {path:?}"))?;
    Ok(nanos / 1_000_000)
}

impl PartHeader {
    /// Extracts the header from the name of a part created before `metadata.json` was introduced:
    /// `RowsCount_BlocksCount_MinTimestamp_MaxTimestamp_Garbage`.
    pub fn parse_from_path(path: &Path) -> Result<Self> {
        let part_name = path.file_name().unwrap_or_default().to_string_lossy();
        let a: Vec<&str> = part_name.split('_').collect();
        ensure!(
            a.len() == 5,
            "unexpected number of substrings in the part name {part_name:?}: got {}; want 5",
            a.len()
        );
        let count = |s: &str, name: &str| {
            s.parse::<u64>().with_context(|| format!("cannot parse {name} from partName {part_name:?}"))
        };
        let timestamp = |s: &str, name: &str| {
            from_user_readable_timestamp(s).with_context(|| format!("cannot parse {name} from partName {part_name:?}"))
        };
        let mut ph = Self {
            rows_count: count(a[0], "rowsCount")?,
            blocks_count: count(a[1], "blocksCount")?,
            min_timestamp: timestamp(a[2], "minTimestamp")?,
            max_timestamp: timestamp(a[3], "maxTimestamp")?,
            min_dedup_interval: 0,
        };
        ph.validate()?;
        ph.min_dedup_interval = read_min_dedup_interval(path).context("cannot read min dedup interval")?;
        Ok(ph)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.min_timestamp <= self.max_timestamp,
            "minTimestamp cannot exceed maxTimestamp; got {} vs {}",
            self.min_timestamp,
            self.max_timestamp
        );
        ensure!(self.rows_count > 0, "rowsCount must be greater than 0; got {}", self.rows_count);
        ensure!(self.blocks_count > 0, "blocksCount must be greater than 0; got {}", self.blocks_count);
        ensure!(
            self.blocks_count <= self.rows_count,
            "blocksCount cannot be bigger than rowsCount; got blocksCount={}, rowsCount={}",
            self.blocks_count,
            self.rows_count
        );
        Ok(())
    }

    /// Reads the metadata of the part at `part_path`.
    pub fn must_read_metadata(part_path: &Path) -> Self {
        let metadata_path = part_path.join(METADATA_FILENAME);
        let ph = if fs::is_path_exist(&metadata_path) {
            let metadata =
                std::fs::read(&metadata_path).unwrap_or_else(|e| panicf!("FATAL: cannot read {metadata_path:?}: {e}"));
            serde_json::from_slice(&metadata).unwrap_or_else(|e| panicf!("FATAL: cannot parse {metadata_path:?}: {e}"))
        } else {
            // This is a part created before v1.90.0. Fall back to reading the metadata from the part name.
            Self::parse_from_path(part_path)
                .unwrap_or_else(|e| panicf!("FATAL: cannot parse metadata from {part_path:?}: {e:#}"))
        };
        if let Err(e) = ph.validate() {
            panicf!("FATAL: invalid metadata at {metadata_path:?}: {e:#}");
        }
        ph
    }

    /// Writes the metadata of the part to `part_path`.
    pub fn must_write_metadata(&self, part_path: &Path) {
        let metadata =
            serde_json::to_vec(self).unwrap_or_else(|e| panicf!("BUG: cannot marshal partHeader metadata: {e}"));
        // There is no need in calling must_write_atomic here, since the file is created only once
        // during part creation and the part directory is synced afterwards.
        fs::must_write_sync(part_path.join(METADATA_FILENAME), &metadata);
    }
}
