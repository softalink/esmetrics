//! The file with the state of a queue.
use std::io;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use vm_fs::fs;

pub(super) const METAINFO_FILENAME: &str = "metainfo.json";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Metainfo {
    pub name: String,
    pub reader_offset: u64,
    pub writer_offset: u64,
}

impl Metainfo {
    pub fn write_to_file(&self, path: &Path) -> Result<()> {
        let data = serde_json::to_vec(self)
            .with_context(|| format!("cannot marshal persistent queue metainfo {self:?}"))?;
        fs::must_write_atomic(path, &data, true);
        Ok(())
    }

    /// Returns `None` if there is no file at `path`.
    pub fn read_from_file(path: &Path) -> Result<Option<Self>> {
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(anyhow!("cannot read {path:?}: {e}")),
        };
        let mi: Self = serde_json::from_slice(&data)
            .with_context(|| format!("cannot unmarshal persistent queue metainfo from {path:?}"))?;
        if mi.reader_offset > mi.writer_offset {
            return Err(anyhow!(
                "invalid data read from {path:?}: readerOffset={} cannot exceed writerOffset={}",
                mi.reader_offset,
                mi.writer_offset
            ));
        }
        Ok(Some(mi))
    }
}
