//! Copying of a backup between remote filesystems.
use std::any::Any;

use anyhow::{Context, Result};
use esm_runtime::{clock, infof};
use esm_util::backupnames::{BACKUP_COMPLETE_FILENAME, BACKUP_METADATA_FILENAME};

use super::backup::{copy_src_parts, delete_dst_parts};
use super::util::{check_parts_inside_dir, get_parts_size};
use crate::common::{RemoteFs, parts_difference};
use crate::fsremote;

/// Copies backup from `src` to `dst`.
pub struct RemoteBackupCopy<'a> {
    /// The number of concurrent workers during the backup.
    pub concurrency: usize,
    /// The copy source.
    pub src: &'a dyn RemoteFs,
    /// The copy destination.
    ///
    /// If dst contains the previous backup data, then dst is updated incrementally,
    /// i.e. only the changed data is copied.
    ///
    /// If dst points to empty dir, then full copy is made.
    pub dst: &'a dyn RemoteFs,
}

impl RemoteBackupCopy<'_> {
    /// Runs copy with the provided settings.
    pub fn run(&self) -> Result<()> {
        let (src, dst) = (self.src, self.dst);
        dst.delete_file(BACKUP_COMPLETE_FILENAME)
            .with_context(|| format!("cannot delete `backup complete` file at {dst}"))?;
        run_copy(src, dst, self.concurrency)?;
        copy_metadata(src, dst).context("cannot store backup metadata")?;
        dst.create_file(BACKUP_COMPLETE_FILENAME, b"")
            .with_context(|| format!("cannot create `backup complete` file at {dst}"))
    }
}

fn copy_metadata(src: &dyn RemoteFs, dst: &dyn RemoteFs) -> Result<()> {
    let metadata =
        src.read_file(BACKUP_METADATA_FILENAME).with_context(|| format!("cannot read metadata from {src}"))?;
    dst.create_file(BACKUP_METADATA_FILENAME, &metadata).with_context(|| format!("cannot create metadata at {dst}"))
}

fn run_copy(src: &dyn RemoteFs, dst: &dyn RemoteFs, concurrency: usize) -> Result<()> {
    let start = clock::monotonic_nanos();
    infof!("starting remote backup copy from {} to {}", src, dst);

    let src_parts = src.list_parts().context("cannot list src parts")?;
    infof!("obtained {} parts from src {}", src_parts.len(), src);
    if let Some(fsr) = (dst as &dyn Any).downcast_ref::<fsremote::Fs>() {
        check_parts_inside_dir(&fsr.dir, &src_parts)?;
    }
    let dst_parts = dst.list_parts().context("cannot list dst parts")?;
    infof!("obtained {} parts from dst {}", dst_parts.len(), dst);

    let backup_size = get_parts_size(&src_parts);
    let parts_to_delete = parts_difference(&dst_parts, &src_parts);
    let delete_size = get_parts_size(&parts_to_delete);
    delete_dst_parts(dst, &parts_to_delete, concurrency).context("cannot delete unneeded parts at dst")?;

    let parts_to_copy = parts_difference(&src_parts, &dst_parts);
    let copy_size = get_parts_size(&parts_to_copy);
    copy_src_parts(src, dst, &parts_to_copy, concurrency).context("cannot server-side copy parts from src to dst")?;

    infof!(
        "remote backup copy from {} to {} is complete; backed up {} bytes in {:.3} seconds; server-side deleted {} bytes; server-side copied {} bytes",
        src,
        dst,
        backup_size,
        (clock::monotonic_nanos() - start) as f64 / 1e9,
        delete_size,
        copy_size
    );
    Ok(())
}
