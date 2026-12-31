//! Backup of a snapshot.
use std::any::Any;
use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result};
use esm_runtime::gofmt::format_duration;
use esm_runtime::{clock, counter, infof};
use esm_util::backupnames::{BACKUP_COMPLETE_FILENAME, BACKUP_METADATA_FILENAME};
use esm_util::snapshotutil;
use esm_util::timeutil::{civil_from_days, get_local_timezone_offset_nsecs};

use super::parallel::{run_both, run_parallel};
use super::pipe::pipe;
use super::util::{Progress, check_parts_inside_dir, get_parts_size};
use crate::common::{OriginFs, Part, RemoteFs, parts_difference, parts_intersect};
use crate::filepath::base;
use crate::{fslocal, fsnil, fsremote};

counter!(BYTES_UPLOADED_TOTAL, "vm_backups_uploaded_bytes_total");

/// Performs backup according to the provided settings.
///
/// Note that the backup works only for VictoriaMetrics snapshots
/// made via `/snapshot/create`. It works improperly on mutable files.
pub struct Backup<'a> {
    /// The number of concurrent workers during the backup.
    pub concurrency: usize,
    /// Backup source.
    pub src: &'a fslocal::Fs,
    /// Backup destination.
    ///
    /// If dst contains the previous backup data, then incremental backup
    /// is made, i.e. only the changed data is uploaded.
    ///
    /// If dst points to empty dir, then full backup is made.
    /// Origin can be set to the previous backup in order to reduce backup duration
    /// and reduce network bandwidth usage.
    pub dst: &'a dyn RemoteFs,
    /// Optional origin for speeding up full backup if dst points to empty dir.
    pub origin: Option<&'a dyn OriginFs>,
}

impl Backup<'_> {
    /// Runs the backup with the provided settings.
    pub fn run(&self) -> Result<()> {
        let (src, dst) = (self.src, self.dst);
        let origin = self.origin.filter(|o| o.to_string() != dst.to_string()).unwrap_or(&fsnil::Fs);
        dst.delete_file(BACKUP_COMPLETE_FILENAME)
            .with_context(|| format!("cannot delete `backup complete` file at {dst}"))?;
        run_backup(src, dst, origin, self.concurrency)?;
        store_metadata(src, dst).context("cannot store backup metadata")?;
        dst.create_file(BACKUP_COMPLETE_FILENAME, b"")
            .with_context(|| format!("cannot create `backup complete` file at {dst}"))
    }
}

/// Formats seconds since the Unix epoch as RFC3339 with the given offset from UTC in seconds.
fn format_rfc3339(timestamp: i64, offset: i64) -> String {
    let t = timestamp + offset;
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let secs = t.rem_euclid(86_400);
    let zone = match offset / 60 {
        0 => "Z".to_owned(),
        mins => format!("{}{:02}:{:02}", if mins < 0 { '-' } else { '+' }, mins.abs() / 60, mins.abs() % 60),
    };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{zone}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn store_metadata(src: &fslocal::Fs, dst: &dyn RemoteFs) -> Result<()> {
    let snapshot_name = base(&src.dir);
    let snapshot_time =
        snapshotutil::time(snapshot_name).with_context(|| format!("cannot decode snapshot name {snapshot_name:?}"))?;
    let created_at = format_rfc3339(snapshot_time, 0);
    let offset = get_local_timezone_offset_nsecs() / 1_000_000_000;
    let completed_at = format_rfc3339(clock::now_nanos().div_euclid(1_000_000_000), offset);
    let metadata = format!(r#"{{"created_at":"{created_at}","completed_at":"{completed_at}"}}"#);
    dst.create_file(BACKUP_METADATA_FILENAME, metadata.as_bytes())
        .with_context(|| format!("cannot create `backup complete` file at {dst}"))
}

fn run_backup(src: &fslocal::Fs, dst: &dyn RemoteFs, origin: &dyn OriginFs, concurrency: usize) -> Result<()> {
    let start = clock::monotonic_nanos();
    infof!("starting backup from {} to {} using origin {}", src, dst, origin);

    let src_parts = src.list_parts().context("cannot list src parts")?;
    infof!("obtained {} parts from src {}", src_parts.len(), src);
    let dst_parts = dst.list_parts().context("cannot list dst parts")?;
    infof!("obtained {} parts from dst {}", dst_parts.len(), dst);
    let origin_parts = origin.list_parts().context("cannot list origin parts")?;
    infof!("obtained {} parts from origin {}", origin_parts.len(), origin);

    if let Some(fsr) = (dst as &dyn Any).downcast_ref::<fsremote::Fs>() {
        check_parts_inside_dir(&fsr.dir, &origin_parts)?;
    }

    let backup_size = get_parts_size(&src_parts);
    let parts_to_delete = parts_difference(&dst_parts, &src_parts);
    let delete_size = get_parts_size(&parts_to_delete);
    delete_dst_parts(dst, &parts_to_delete, concurrency).context("cannot delete unneeded parts at dst")?;

    let parts_to_copy = parts_difference(&src_parts, &dst_parts);
    let origin_parts_to_copy = parts_intersect(&origin_parts, &parts_to_copy);
    let copy_size = get_parts_size(&origin_parts_to_copy);
    copy_src_parts(origin, dst, &origin_parts_to_copy, concurrency)
        .context("cannot server-side copy origin parts to dst")?;

    let src_copy_parts = parts_difference(&parts_to_copy, &origin_parts);
    let upload_size = get_parts_size(&src_copy_parts);
    if !src_copy_parts.is_empty() {
        infof!("uploading {} parts from {} to {}", src_copy_parts.len(), src, dst);
        upload_parts(src, dst, &src_copy_parts, concurrency)?;
    }

    infof!(
        "backup from {} to {} with origin {} is complete; backed up {} bytes in {:.3} seconds; server-side deleted {} bytes; server-side copied {} bytes; uploaded {} bytes",
        src,
        dst,
        origin,
        backup_size,
        (clock::monotonic_nanos() - start) as f64 / 1e9,
        delete_size,
        copy_size,
        upload_size
    );
    Ok(())
}

fn upload_parts(src: &fslocal::Fs, dst: &dyn RemoteFs, parts: &[Part], concurrency: usize) -> Result<()> {
    let upload_size = get_parts_size(parts);
    let bytes_uploaded = AtomicU64::new(0);
    let upload = |p: &Part| {
        infof!("uploading {} from {} to {}", p, src, dst);
        let r = src.new_reader(p).with_context(|| format!("cannot create reader for {p} from {src}"))?;
        let mut r = StatReader { r, bytes_read: &bytes_uploaded };
        dst.upload_part(p, &mut r).with_context(|| format!("cannot upload {p} to {dst}"))
    };
    run_parallel(None, concurrency, parts, upload, |elapsed| {
        let n = bytes_uploaded.load(Ordering::Relaxed);
        let Some(p) = Progress::new(n, upload_size, elapsed) else { return };
        infof!(
            "uploaded {} out of {} bytes ({:.2}%) from {} to {} in {}; estimated time to completion: {}",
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

struct StatReader<'a, R> {
    r: R,
    bytes_read: &'a AtomicU64,
}

impl<R: Read> Read for StatReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(buf)?;
        self.bytes_read.fetch_add(n as u64, Ordering::Relaxed);
        BYTES_UPLOADED_TOTAL.add(n as u64);
        Ok(n)
    }
}

pub(super) fn delete_dst_parts(dst: &dyn RemoteFs, parts_to_delete: &[Part], concurrency: usize) -> Result<()> {
    if parts_to_delete.is_empty() {
        return Ok(());
    }
    infof!("deleting {} parts from {}", parts_to_delete.len(), dst);
    let deleted_parts = AtomicU64::new(0);
    let delete = |p: &Part| {
        infof!("deleting {} from {}", p, dst);
        dst.delete_part(p).with_context(|| format!("cannot delete {p} from {dst}"))?;
        deleted_parts.fetch_add(1, Ordering::Relaxed);
        Ok(())
    };
    run_parallel(None, concurrency, parts_to_delete, delete, |elapsed| {
        let n = deleted_parts.load(Ordering::Relaxed);
        infof!("deleted {} out of {} parts from {} in {}", n, parts_to_delete.len(), dst, format_duration(elapsed));
    })?;
    dst.remove_empty_dirs().with_context(|| format!("cannot remove empty directories at {dst}"))
}

pub(super) fn copy_src_parts(
    src: &dyn OriginFs,
    dst: &dyn RemoteFs,
    parts_to_copy: &[Part],
    concurrency: usize,
) -> Result<()> {
    if parts_to_copy.is_empty() {
        return Ok(());
    }
    infof!("server-side copying {} parts from {} to {}", parts_to_copy.len(), src, dst);
    let copied_parts = AtomicU64::new(0);
    let is_same_type = (src as &dyn Any).type_id() == (dst as &dyn Any).type_id();
    let cross_type_src = src.as_remote().filter(|_| !is_same_type);
    let how = if cross_type_src.is_some() { "cross type" } else { "server-side" };
    let copy = |p: &Part| {
        infof!("{} copying {} from {} to {}", how, p, src, dst);
        let result = match cross_type_src {
            Some(src) => cross_type_copy(src, dst, p),
            None => dst.copy_part(src, p),
        };
        result.with_context(|| format!("cannot copy {p} from {src} to {dst}"))?;
        copied_parts.fetch_add(1, Ordering::Relaxed);
        Ok(())
    };
    run_parallel(None, concurrency, parts_to_copy, copy, |elapsed| {
        let (n, elapsed) = (copied_parts.load(Ordering::Relaxed), format_duration(elapsed));
        infof!("{} copied {} out of {} parts from {} to {} in {}", how, n, parts_to_copy.len(), src, dst, elapsed);
    })
}

/// Downloads part `p` from `src` and uploads it to `dst`.
///
/// This is used when src and dst have different types (e.g., S3 to GCS). The pipe allows the download to run ahead of
/// the upload for better throughput.
fn cross_type_copy(src: &dyn RemoteFs, dst: &dyn RemoteFs, p: &Part) -> Result<()> {
    let (mut w, mut r) = pipe();
    let download = move || {
        let result = src.download_part(p, &mut w);
        w.finish(result)
    };
    let upload = move || dst.upload_part(p, &mut r);
    let (download, upload) = run_both(download, upload)?;
    // Check upload error first - if upload failed, that's the root cause.
    upload.with_context(|| format!("cannot upload {p} to {dst}"))?;
    download.with_context(|| format!("cannot download {p} from {src}"))
}

#[cfg(test)]
mod tests;
