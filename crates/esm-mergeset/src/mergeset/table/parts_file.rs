//! The list of parts on disk, and snapshots.
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use esm_fs::fs;
use esm_runtime::{clock, infof, panicf};

use super::TableInner;
use crate::mergeset::filenames::PARTS_FILENAME;
use crate::mergeset::part_wrapper::{PartWrapper, Parts};

/// Opens the parts of the table at `path` and deletes everything left after an unclean shutdown.
pub(super) fn must_open_parts(path: &Path) -> Parts {
    // These directories may be left after the upgrade to v1.90.0 and newer versions.
    fs::must_remove_dir(path.join("txn"));
    fs::must_remove_dir(path.join("tmp"));

    let parts_file = path.join(PARTS_FILENAME);
    let part_names = must_read_part_names(&parts_file, path);
    for name in &part_names {
        // This can't happen under normal operation, including unclean shutdown, so manual action is needed.
        let part_path = path.join(name);
        if !fs::is_path_exist(&part_path) {
            panicf!(
                "FATAL: part {part_path:?} is listed in {parts_file:?}, but is missing on disk; ensure {parts_file:?} contents is not corrupted; remove {part_path:?} from {parts_file:?} in order to restore access to the remaining data"
            );
        }
    }
    for entry in fs::must_read_dir(path) {
        let name = entry.file_name();
        if fs::is_dir_or_symlink(&entry) && !part_names.iter().any(|x| name == x.as_str()) {
            let delete_path = entry.path();
            infof!(
                "deleting {delete_path:?} because it isn't listed in {parts_file:?}; this is the expected case after unclean shutdown"
            );
            fs::must_remove_dir(&delete_path);
        }
    }

    let pws: Parts = part_names.iter().map(|name| PartWrapper::must_open_file_part(&path.join(name))).collect();
    if !fs::is_path_exist(&parts_file) {
        // This protects from crash loops just after the migration from versions below v1.90.0.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4336
        must_write_part_names(&pws, path);
    }
    pws
}

/// The number after which parts are named. The names of the existing parts are never reused.
pub(super) fn initial_merge_idx(pws: &[Arc<PartWrapper>]) -> u64 {
    let existing = pws.iter().filter_map(|pw| u64::from_str_radix(&part_name(pw), 16).ok());
    // Names close to the maximum can't be made of the current time.
    let existing = existing.filter(|&idx| idx < 1 << 63);
    existing.fold(clock::now_nanos().unsigned_abs(), u64::max)
}

fn part_name(pw: &PartWrapper) -> String {
    pw.p.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Atomically stores the names of the file parts among `pws` in `dst_dir`.
pub(super) fn must_write_part_names(pws: &[Arc<PartWrapper>], dst_dir: &Path) {
    let mut names: Vec<String> = pws.iter().filter(|pw| !pw.is_inmemory()).map(|pw| part_name(pw)).collect();
    names.sort_unstable();
    let data = serde_json::to_vec(&names).unwrap_or_else(|e| panicf!("BUG: cannot marshal partNames to JSON: {e}"));
    fs::must_write_atomic(dst_dir.join(PARTS_FILENAME), &data, true);
}

fn must_read_part_names(parts_file: &Path, src_dir: &Path) -> Vec<String> {
    if fs::is_path_exist(parts_file) {
        let data = std::fs::read(parts_file).unwrap_or_else(|e| panicf!("FATAL: cannot read {parts_file:?}: {e}"));
        let names: Option<Vec<String>> =
            serde_json::from_slice(&data).unwrap_or_else(|e| panicf!("FATAL: cannot parse {parts_file:?}: {e}"));
        let names = names.unwrap_or_default();
        if let Some(name) = names.iter().find(|name| !fs::is_entry_name(name)) {
            panicf!(
                "FATAL: invalid part name {name:?} in {parts_file:?}; ensure {parts_file:?} contents is not corrupted"
            );
        }
        return names;
    }
    // The table was created by a version prior to v1.90.0, so all the directories are parts.
    let entries = fs::must_read_dir(src_dir);
    let names = entries.iter().filter(|e| fs::is_dir_or_symlink(e)).map(|e| e.file_name().into_string());
    let names = names.map(|name| name.unwrap_or_else(|name| panicf!("FATAL: unexpected part name {name:?}")));
    names.filter(|name| !is_special_dir(name)).collect()
}

/// These directories aren't used anymore, but may exist in old tables.
fn is_special_dir(name: &str) -> bool {
    matches!(name, "tmp" | "txn" | "snapshots" | "cache")
}

impl TableInner {
    pub(super) fn create_snapshot_at(
        self: &Arc<Self>,
        dst_dir: &Path,
        check_cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let absolute = |path: &Path| {
            std::path::absolute(path).unwrap_or_else(|e| panicf!("FATAL: cannot obtain absolute dir for {path:?}: {e}"))
        };
        let (src_dir, dst_dir) = (absolute(&self.path), absolute(dst_dir));
        if dst_dir.starts_with(&src_dir) {
            panicf!("BUG: cannot create snapshot {dst_dir:?} inside the data dir {src_dir:?}");
        }

        self.flush_added_items_to_files(true);

        fs::must_mkdir_fail_if_exist(&dst_dir);
        let mut pws = Parts::new();
        self.append_parts(&mut pws);
        // The remaining in-memory parts contain only the data added in the meantime.
        pws.retain(|pw| !pw.is_inmemory());
        must_write_part_names(&pws, &dst_dir);
        for pw in &pws {
            check_cancelled()?;
            fs::must_hard_link_files(&pw.p.path, dst_dir.join(part_name(pw)));
        }
        check_cancelled()?;
        fs::must_sync_path_and_parent_dir(&dst_dir);
        Ok(())
    }
}
