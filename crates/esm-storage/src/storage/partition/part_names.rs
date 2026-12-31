//! The list of file-based parts, which is stored in `parts.json`, and opening of these parts.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use esm_fs::fs;
use esm_runtime::{infof, panicf};
use serde::{Deserialize, Serialize};

use super::{PartWrapper, PartWrappers};
use crate::storage::filenames::{PARTS_FILENAME, SNAPSHOTS_DIRNAME};
use crate::storage::part::Part;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub(super) struct PartNames {
    #[serde(deserialize_with = "nullable")]
    pub(super) small: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub(super) big: Vec<String>,
}

/// Go writes nil slices as `null`.
fn nullable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

pub(super) fn must_open_parts(parts_file: &Path, path: &Path, part_names: &[String]) -> PartWrappers {
    // Remove txn and tmp directories, which may be left after the upgrade to v1.90.0 and newer versions.
    fs::must_remove_dir(path.join("txn"));
    fs::must_remove_dir(path.join("tmp"));

    // Make sure all the listed parts exist. If a part is missing, then manual action from the user is needed,
    // since this is unexpected state, which cannot occur under normal operation, including unclean shutdown.
    for part_name in part_names {
        let part_path = path.join(part_name);
        if !fs::is_path_exist(&part_path) {
            panicf!(
                "FATAL: part {part_path:?} is listed in {parts_file:?}, but is missing on disk; ensure {parts_file:?} contents is not corrupted; remove {part_path:?} from {parts_file:?} in order to restore access to the remaining data"
            );
        }
    }

    // Remove dirs missing in part_names. These dirs may be left after unclean shutdown
    // or after the update from versions prior to v1.90.0.
    let known: HashSet<_> = part_names.iter().map(String::as_str).collect();
    for entry in fs::must_read_dir(path) {
        if fs::is_dir_or_symlink(&entry) && !entry.file_name().to_str().is_some_and(|name| known.contains(name)) {
            let delete_path = entry.path();
            infof!(
                "deleting {:?} because it isn't listed in {:?}; this is the expected case after unclean shutdown",
                delete_path,
                parts_file
            );
            fs::must_remove_dir(&delete_path);
        }
    }

    part_names.iter().map(|part_name| PartWrapper::new(Part::must_open(&path.join(part_name)), 0)).collect()
}

/// Atomically writes the names of file-based parts to `dst_dir`.
pub(super) fn must_write_part_names(small: &[Arc<PartWrapper>], big: &[Arc<PartWrapper>], dst_dir: &Path) {
    let part_names = PartNames { small: get_part_names(small), big: get_part_names(big) };
    let data =
        serde_json::to_vec(&part_names).unwrap_or_else(|e| panicf!("BUG: cannot marshal partNames to JSON: {e}"));
    fs::must_write_atomic(dst_dir.join(PARTS_FILENAME), &data, true);
}

fn get_part_names(pws: &[Arc<PartWrapper>]) -> Vec<String> {
    let mut part_names: Vec<_> = pws
        .iter()
        .filter(|pw| !pw.p.is_inmemory())
        .map(|pw| pw.p.path().file_name().unwrap_or_default().to_string_lossy().into_owned())
        .collect();
    part_names.sort_unstable();
    part_names
}

pub(super) fn must_read_part_names(parts_file: &Path, small_parts_path: &Path, big_parts_path: &Path) -> PartNames {
    if fs::is_path_exist(parts_file) {
        let data = std::fs::read(parts_file).unwrap_or_else(|e| panicf!("FATAL: cannot read {parts_file:?}: {e}"));
        let names: PartNames =
            serde_json::from_slice(&data).unwrap_or_else(|e| panicf!("FATAL: cannot parse {parts_file:?}: {e}"));
        if let Some(name) = names.small.iter().chain(&names.big).find(|name| !fs::is_entry_name(name)) {
            panicf!(
                "FATAL: invalid part name {name:?} in {parts_file:?}; ensure {parts_file:?} contents is not corrupted"
            );
        }
        return names;
    }
    // The file is missing. This is the upgrade from versions previous to v1.90.0.
    PartNames {
        small: must_read_part_names_from_dir(small_parts_path),
        big: must_read_part_names_from_dir(big_parts_path),
    }
}

fn must_read_part_names_from_dir(src_dir: &Path) -> Vec<String> {
    let mut part_names: Vec<_> = fs::must_read_dir(src_dir)
        .iter()
        .filter(|entry| fs::is_dir_or_symlink(entry))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !is_special_dir(name))
        .collect();
    part_names.sort_unstable();
    part_names
}

fn is_special_dir(name: &str) -> bool {
    name == "tmp" || name == "txn" || name == SNAPSHOTS_DIRNAME
}
