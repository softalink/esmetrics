//! The part header, stored in `metadata.json`.
use std::fmt;
use std::path::Path;

use esm_fs::fs;
use esm_runtime::panicf;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::encoding::hex_upper;
use super::filenames::METADATA_FILENAME;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub(super) struct PartHeader {
    /// The number of items the part contains.
    pub(super) items_count: u64,
    /// The number of blocks the part contains.
    pub(super) blocks_count: u64,
    #[serde(serialize_with = "to_hex", deserialize_with = "from_hex")]
    pub(super) first_item: Vec<u8>,
    #[serde(serialize_with = "to_hex", deserialize_with = "from_hex")]
    pub(super) last_item: Vec<u8>,
}

fn to_hex<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&hex_upper(b).to_ascii_lowercase())
}

fn from_hex<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let s = String::deserialize(d)?;
    let digits: Option<Vec<u8>> = s.chars().map(|c| c.to_digit(16).map(|x| x as u8)).collect();
    match digits {
        Some(digits) if digits.len() % 2 == 0 => {
            Ok(digits.as_chunks::<2>().0.iter().map(|[hi, lo]| hi << 4 | lo).collect())
        }
        _ => Err(serde::de::Error::custom(format_args!("cannot hex-decode {s:?}"))),
    }
}

impl fmt::Display for PartHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "partHeader{{itemsCount: {}, blocksCount: {}, firstItem: {}, lastItem: {}}}",
            self.items_count,
            self.blocks_count,
            hex_upper(&self.first_item),
            hex_upper(&self.last_item)
        )
    }
}

impl PartHeader {
    pub(super) fn must_read_metadata(part_path: &Path) -> Self {
        let path = part_path.join(METADATA_FILENAME);
        let metadata = std::fs::read(&path).unwrap_or_else(|e| panicf!("FATAL: cannot read {path:?}: {e}"));
        let ph: Self =
            serde_json::from_slice(&metadata).unwrap_or_else(|e| panicf!("FATAL: cannot parse {path:?}: {e}"));
        if ph.items_count == 0 {
            panicf!("FATAL: part {part_path:?} cannot contain zero items");
        }
        if ph.blocks_count == 0 {
            panicf!("FATAL: part {part_path:?} cannot contain zero blocks");
        }
        if ph.blocks_count > ph.items_count {
            panicf!(
                "FATAL: the number of blocks cannot exceed the number of items in the part {part_path:?}; got blocksCount={}, itemsCount={}",
                ph.blocks_count,
                ph.items_count
            );
        }
        ph
    }

    /// Writes the metadata without syncing the directory, which the caller must do.
    pub(super) fn must_write_metadata(&self, part_path: &Path) {
        let metadata =
            serde_json::to_vec(self).unwrap_or_else(|e| panicf!("BUG: cannot marshal partHeader metadata: {e}"));
        // There is no need in an atomic write, since the file is created only once, together with the part.
        fs::must_write_sync(part_path.join(METADATA_FILENAME), &metadata);
    }
}
