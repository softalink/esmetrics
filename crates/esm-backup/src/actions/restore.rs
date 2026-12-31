//! Restore of a backup.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::BufRead;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use esm_fs::fs::{must_create_flock_file, must_mkdir_if_not_exist, must_remove_path};
use esm_runtime::{clock, counter, infof, warnf};
use esm_util::backupnames::{BACKUP_COMPLETE_FILENAME, RESTORE_IN_PROGRESS_FILENAME};
use esm_util::regexutil::CompiledRegex;
use esm_util::timeutil::{days_from_civil, parse_digits};

use super::parallel::{run_both, run_parallel};
use super::pipe::pipe;
use super::util::{Progress, check_parts_inside_dir, get_parts_size};
use crate::common::{Part, RemoteFs, parts_difference, sort_parts};
use crate::filepath::join;
use crate::{Context, fslocal};

counter!(BYTES_DOWNLOADED_TOTAL, "vm_backups_downloaded_bytes_total");

/// Restores data according to the provided settings.
///
/// Note that the restore works only for VictoriaMetrics backups made from snapshots.
/// It works improperly on mutable files.
pub struct Restore<'a> {
    /// The number of concurrent workers to run during restore.
    pub concurrency: usize,
    /// The source containing backed up data.
    pub src: &'a dyn RemoteFs,
    /// The destination to restore the data.
    ///
    /// If dst points to existing directory, then incremental restore is performed,
    /// i.e. only new data is downloaded from src.
    pub dst: &'a mut fslocal::Fs,
    /// May be set in order to skip the check for the `backup complete` file in src.
    ///
    /// This may be needed for restoring from old backups with missing `backup complete` file.
    pub skip_backup_complete_check: bool,
    /// May be set in order to skip preallocation of files during restore.
    ///
    /// This will likely be slower in most cases, but allows restores to resume mid file.
    pub skip_preallocation: bool,
    /// If non-zero, restores every monthly partition that overlaps the last `restore_since`.
    /// Partitions are restored whole, so they may contain data older than `restore_since`.
    ///
    /// For example, 5 days on 2026-11-03 restore 2026_10 and 2026_11.
    pub restore_since: Duration,
    /// A regular expression matched against partition names (YYYY_MM). Only partitions whose name matches are
    /// restored; all other partitions are skipped. Non-partition files (metadata, etc.) are always restored
    /// regardless of this setting.
    pub restore_partitions: Option<CompiledRegex>,
    /// Allows a partial restore of a backup containing the legacy non-partitioned indexdb.
    pub allow_partial_restore_without_legacy_index: bool,
}

impl Restore<'_> {
    /// Runs the restore with the provided settings.
    pub fn run(&mut self, ctx: &Context) -> Result<()> {
        let start = clock::monotonic_nanos();

        // Make sure VictoriaMetrics doesn't run during the restore process.
        must_mkdir_if_not_exist(&self.dst.dir);
        let _flock = must_create_flock_file(&self.dst.dir);

        let lock_path = join(&self.dst.dir, RESTORE_IN_PROGRESS_FILENAME);
        File::create(&lock_path).with_context(|| format!("cannot create restore lock file {lock_path:?}"))?;
        if !self.skip_preallocation {
            self.dst.use_tmp_files = true;
        }
        let (src, dst) = (self.src, &*self.dst);
        if !self.skip_backup_complete_check && !src.has_file(BACKUP_COMPLETE_FILENAME)? {
            bail!(
                "cannot find {BACKUP_COMPLETE_FILENAME} file in {src}; this means either incomplete backup or old backup; pass -skipBackupCompleteCheck command-line flag if you still need restoring from this backup"
            );
        }

        infof!("starting restore from {} to {}", src, dst);
        dst.cleanup_tmp_files().with_context(|| format!("cannot cleanup temporary files at {dst}"))?;

        let src_parts = self.list_src_parts()?;
        infof!("obtaining list of parts at {}", dst);
        let dst_parts = dst.list_parts().context("cannot list dst parts")?;
        let backup_size = get_parts_size(&src_parts);
        check_parts_cover_files(&src_parts)?;
        let delete_size = delete_changed_files(dst, &parts_difference(&dst_parts, &src_parts))?;

        // Re-read dst_parts, since additional parts may be removed on the previous step.
        let dst_parts = dst.list_parts().context("cannot list dst parts after the deletion")?;
        let parts_to_copy = parts_difference(&src_parts, &dst_parts);
        let download_size = get_parts_size(&parts_to_copy);
        if !parts_to_copy.is_empty() {
            infof!("downloading {} parts from {} to {}", parts_to_copy.len(), src, dst);
            self.download_parts(ctx, parts_to_copy, download_size)?;
        }

        infof!(
            "restored {} bytes from backup in {:.3} seconds; deleted {} bytes; downloaded {} bytes",
            backup_size,
            (clock::monotonic_nanos() - start) as f64 / 1e9,
            delete_size,
            download_size
        );
        must_remove_path(&lock_path);
        Ok(())
    }

    /// The parts to restore, sorted by path and offset.
    fn list_src_parts(&self) -> Result<Vec<Part>> {
        infof!("obtaining list of parts at {}", self.src);
        let mut parts = self.src.list_parts().context("cannot list src parts")?;
        check_parts_inside_dir(&self.dst.dir, &parts)?;
        if !self.restore_since.is_zero() || self.restore_partitions.is_some() {
            if parts.iter().any(|p| p.path.starts_with("indexdb/")) {
                if !self.allow_partial_restore_without_legacy_index {
                    bail!(
                        "the backup contains the legacy non-partitioned IndexDB, which isn't restored when -restoreSince or -restorePartitions is set; data written before the upgrade to v1.133.0 won't be searchable after the restore; run a full restore if you need such data, or pass -allowPartialRestoreWithoutLegacyIndex if all the selected partitions were written after the upgrade; see https://docs.victoriametrics.com/victoriametrics/vmrestore/#partial-restore"
                    );
                }
                warnf!(
                    "skipping the legacy non-partitioned IndexDB, since -allowPartialRestoreWithoutLegacyIndex is set; data in the selected partitions written before the upgrade to v1.133.0 won't be searchable after the restore"
                );
            }
            let now = clock::now_nanos();
            parts = filter_partitions(parts, self.restore_since, self.restore_partitions.as_ref(), now)?;
        }
        sort_parts(&mut parts);
        Ok(parts)
    }

    fn download_parts(&self, ctx: &Context, parts: Vec<Part>, download_size: u64) -> Result<()> {
        let (src, dst) = (self.src, &*self.dst);
        let mut per_path: BTreeMap<String, Vec<Part>> = BTreeMap::new();
        for p in parts {
            per_path.entry(p.path.clone()).or_default().push(p);
        }
        let files: Vec<Vec<Part>> = per_path.into_values().collect();
        let bytes_downloaded = AtomicU64::new(0);
        // The parts of a file are sorted, so its size grows properly during the download.
        let download_file = |parts: &Vec<Part>| {
            let first = &parts[0];
            if !self.skip_preallocation {
                dst.preallocate_file(first).with_context(|| format!("cannot preallocate {}", first.path))?;
            }
            for p in parts {
                infof!("downloading {} from {} to {}", p, src, dst);
                pipelined_download(src, dst, p, &bytes_downloaded)?;
            }
            dst.finalize_file(first).with_context(|| format!("cannot finalize {}", first.path))
        };
        run_parallel(Some(ctx), self.concurrency, &files, download_file, |elapsed| {
            let n = bytes_downloaded.load(Ordering::Relaxed);
            let Some(p) = Progress::new(n, download_size, elapsed) else { return };
            infof!(
                "downloaded {} out of {} bytes ({:.2}%) from {} to {} in {}; estimated time to completion: {}",
                p.done,
                p.total,
                p.percent,
                src,
                dst,
                p.elapsed,
                p.eta
            );
        })
    }
}

/// Validates the sorted `parts`. They must cover the whole files.
fn check_parts_cover_files(parts: &[Part]) -> Result<()> {
    let mut offset = 0u64;
    let mut old = &Part::default();
    for p in parts {
        if p.path != old.path {
            if offset != old.file_size {
                bail!("invalid size for {:?}; got {offset}; want {}", old.path, old.file_size);
            }
            old = p;
            offset = 0;
        }
        if p.offset < offset {
            bail!("there is an overlap in {} bytes between {old} and {p}", offset - p.offset);
        }
        if p.offset > offset {
            if offset == 0 {
                bail!("there is a gap in {} bytes from file start to {p}", p.offset);
            }
            bail!("there is a gap in {} bytes between {old} and {p}", p.offset - offset);
        }
        if p.size != p.actual_size {
            bail!("invalid size for {p}; got {}; want {}", p.actual_size, p.size);
        }
        // The names of the parts come from the storage, so the sum may overflow.
        offset = offset.saturating_add(p.size);
    }
    if offset != old.file_size {
        bail!("invalid size for {:?}; got {offset}; want {}", old.path, old.file_size);
    }
    Ok(())
}

/// Deletes the files of `parts_to_delete` from `dst` and returns their size.
fn delete_changed_files(dst: &fslocal::Fs, parts_to_delete: &[Part]) -> Result<u64> {
    if parts_to_delete.is_empty() {
        return Ok(0);
    }
    // Remove only files with the missing part at offset 0.
    // Assume other files are partially downloaded during the previous Restore::run call,
    // so only the last part in them may be incomplete.
    // The last part for partially downloaded files will be re-downloaded later.
    // This addresses https://github.com/VictoriaMetrics/VictoriaMetrics/issues/487 .
    let paths: BTreeSet<&str> = parts_to_delete.iter().filter(|p| p.offset == 0).map(|p| p.path.as_str()).collect();
    infof!("deleting {} files from {}", paths.len(), dst);
    let mut delete_size = 0;
    for path in paths {
        infof!("deleting {} from {}", path, dst);
        delete_size += dst.delete_path(path).with_context(|| format!("cannot delete {path} from {dst}"))?;
    }
    dst.remove_empty_dirs().with_context(|| format!("cannot remove empty directories at {dst}"))?;
    Ok(delete_size)
}

fn pipelined_download(src: &dyn RemoteFs, dst: &fslocal::Fs, p: &Part, bytes_downloaded: &AtomicU64) -> Result<()> {
    let mut file = dst.new_direct_writer(p).with_context(|| format!("cannot create writer for {p} to {dst}"))?;
    let (mut w, r) = pipe();
    let download = move || {
        let result = src.download_part(p, &mut w);
        w.finish(result)
    };
    let write = || -> std::io::Result<()> {
        // The reader must be dropped at the end, so that a blocked download fails.
        let mut r = r;
        loop {
            let data = r.fill_buf()?;
            if data.is_empty() {
                return Ok(());
            }
            file.write_all(data)?;
            let n = data.len();
            r.consume(n);
            bytes_downloaded.fetch_add(n as u64, Ordering::Relaxed);
            BYTES_DOWNLOADED_TOTAL.add(n as u64);
        }
    };
    let (downloaded, written) = run_both(download, write)?;
    written.with_context(|| format!("cannot write {p} to {dst}"))?;
    downloaded.with_context(|| format!("cannot download {p} from {src}"))?;
    file.close().with_context(|| format!("cannot close writer for {p} at {dst}"))
}

/// Parses a `YYYY_MM` name of a partition.
fn parse_partition_name(name: &str) -> Option<(i64, i64)> {
    let (year, month) = name.split_once('_')?;
    if year.len() != 4 || month.len() != 2 {
        return None;
    }
    Some((parse_digits(year)?, parse_digits(month).filter(|m| (1..=12).contains(m))?))
}

/// Returns `YYYY_MM` for a `data/{small,big,indexdb}/YYYY_MM/...` path, or `""` otherwise.
fn extract_partition_name(part_path: &str) -> &str {
    let rest = ["data/small/", "data/big/", "data/indexdb/"].iter().find_map(|prefix| part_path.strip_prefix(prefix));
    let name = rest.and_then(|rest| rest.split_once('/')).map_or("", |(name, _)| name);
    if parse_partition_name(name).is_some() { name } else { "" }
}

/// Keeps non-partition parts and the partitions selected by `restore_since` and `partition_re`. `now` is in
/// nanoseconds since the Unix epoch.
///
/// The legacy non-partitioned indexdb is skipped. See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/7599>
/// It returns an error if the backup contains partitions, but none of them is selected.
fn filter_partitions(
    src_parts: Vec<Part>,
    restore_since: Duration,
    partition_re: Option<&CompiledRegex>,
    now: i64,
) -> Result<Vec<Part>> {
    let since = (!restore_since.is_zero()).then(|| i128::from(now) - restore_since.as_nanos() as i128);
    // Keep the whole monthly partition if it overlaps the last restore_since, i.e. [since, now].
    let is_selected = |name: &str| {
        if partition_re.is_some_and(|re| !re.is_match(name)) {
            return false;
        }
        let (Some(since), Some((y, m))) = (since, parse_partition_name(name)) else { return true };
        let (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        i128::from(days_from_civil(y, m, 1)) * 86_400 * 1_000_000_000 > since
    };
    let (mut kept, mut skipped) = (BTreeSet::new(), BTreeSet::new());
    let mut kept_parts = Vec::new();
    for p in src_parts {
        // Skip the legacy indexdb: it can't be matched against partitions,
        // and it is usually big, so restoring it would defeat the disk savings.
        if p.path.starts_with("indexdb/") {
            continue;
        }
        let name = extract_partition_name(&p.path);
        // Non-partition files (snapshots, etc.) are always included.
        if !name.is_empty() {
            if !is_selected(name) {
                skipped.insert(name.to_owned());
                continue;
            }
            kept.insert(name.to_owned());
        }
        kept_parts.push(p);
    }
    if !skipped.is_empty() && kept.is_empty() {
        bail!(
            "-restoreSince and -restorePartitions don't select any of {} partitions in the backup; check the flag values",
            skipped.len()
        );
    }
    if !skipped.is_empty() {
        infof!("skipped {} partitions outside the requested restore range", skipped.len());
    }
    Ok(kept_parts)
}

#[cfg(test)]
mod tests;
