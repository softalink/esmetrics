//! `lib/snapshot/snapshotutil`: names of snapshots.
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use vm_runtime::clock;

use crate::storage::time::{format_compact_date_time, parse_compact_date_time};

const SNAPSHOT_NAME_REGEXP: &str = "^[0-9]{14}-[0-9A-Fa-f]+$";

/// Validates `snapshot_name`.
pub fn validate(snapshot_name: &str) -> Result<()> {
    time(snapshot_name).map(drop)
}

/// Returns the creation time of the snapshot in seconds since the Unix epoch from its name.
pub fn time(snapshot_name: &str) -> Result<i64> {
    let s = snapshot_name
        .split_once('-')
        .filter(|(s, idx)| {
            s.len() == 14
                && s.bytes().all(|c| c.is_ascii_digit())
                && !idx.is_empty()
                && idx.bytes().all(|c| c.is_ascii_hexdigit())
        })
        .map(|(s, _)| s)
        .with_context(|| {
            format!("unexpected snapshot name={snapshot_name:?}; it must match {SNAPSHOT_NAME_REGEXP:?} regexp")
        })?;
    parse_compact_date_time(s)
        .with_context(|| format!("unexpected timestamp={s:?} in snapshot name; it must match YYYYMMDDhhmmss pattern"))
}

/// Returns new name for new snapshot.
pub fn new_name() -> String {
    static SNAPSHOT_IDX: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(clock::now_nanos() as u64));
    let idx = SNAPSHOT_IDX.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{}-{idx:08X}", format_compact_date_time(clock::now_nanos().div_euclid(1_000_000_000)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_failure() {
        let f = |snapshot_name: &str| assert!(validate(snapshot_name).is_err(), "{snapshot_name}");
        // empty snapshot name
        f("");
        // short snapshot name
        f("foo");
        // short first part of the snapshot name
        f("2022050312163-16EB56ADB4110CF2");
        // invalid time part snapshot name
        f("00000000000000-16EB56ADB4110CF2");
        // not enough parts of the snapshot name
        f("2022050312163816EB56ADB4110CF2");
    }

    #[test]
    fn validate_success() {
        let f = |snapshot_name: &str| validate(snapshot_name).unwrap();
        // short second part of the snapshot name - this is OK
        f("20220503121638-16EB56ADB4110CF");
        // correct snapshot name
        f("20220503121638-16EB56ADB4110CF2");
    }

    #[test]
    fn time_and_new_name() {
        assert_eq!(time("20220503121638-16EB56ADB4110CF2").unwrap(), 1_651_580_198);
        let (name1, name2) = (new_name(), new_name());
        assert_ne!(name1, name2);
        assert!((clock::now_secs() as i64 - time(&name1).unwrap()).abs() <= 1, "{name1}");
    }
}
