//! The minimum timestamp for which composite index entries are available.
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use esm_fs::fs;
use esm_runtime::{clock, errorf};

use crate::storage::time::MSEC_PER_DAY;

/// Loads the timestamp from `metadata_dir`. It is created if it is missing.
pub(super) fn must_get_min_timestamp(metadata_dir: &Path, is_empty_db: bool) -> i64 {
    let path = metadata_dir.join("minTimestampForCompositeIndex");
    match load(&path) {
        Ok(Some(min_timestamp)) => return min_timestamp,
        Ok(None) => {}
        Err(e) => errorf!("cannot read minTimestampForCompositeIndex, so trying to re-create it; error: {:#}", e),
    }
    let date = if is_empty_db {
        0
    } else {
        // The current and the next day can already contain non-composite indexes,
        // so they cannot be queried with composite indexes.
        clock::now_millis() / MSEC_PER_DAY + 2
    };
    let min_timestamp = date * MSEC_PER_DAY;
    let mut data = Vec::new();
    esm_encoding::encoding::marshal_int64(&mut data, min_timestamp);
    fs::must_write_atomic(&path, &data, true);
    min_timestamp
}

fn load(path: &Path) -> Result<Option<i64>> {
    let data = match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result.with_context(|| format!("cannot read {path:?}"))?,
    };
    let data: &[u8; 8] = data
        .as_slice()
        .try_into()
        .map_err(|_| anyhow!("unexpected length of {path:?}; got {} bytes; want 8 bytes", data.len()))?;
    Ok(Some(esm_encoding::encoding::unmarshal_int64(data)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(must_get_min_timestamp(dir.path(), true), 0);
        // The stored value is used even if the storage isn't empty anymore.
        assert_eq!(must_get_min_timestamp(dir.path(), false), 0);

        let dir = tempfile::tempdir().unwrap();
        let want = (clock::now_millis() / MSEC_PER_DAY + 2) * MSEC_PER_DAY;
        let got = must_get_min_timestamp(dir.path(), false);
        assert!(got == want || got == want + MSEC_PER_DAY, "{got}");
        assert_eq!(must_get_min_timestamp(dir.path(), true), got);

        // Invalid file is re-created.
        std::fs::write(dir.path().join("minTimestampForCompositeIndex"), b"foo").unwrap();
        assert_eq!(must_get_min_timestamp(dir.path(), true), 0);
    }
}
