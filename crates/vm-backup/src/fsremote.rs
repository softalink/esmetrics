//! `lib/backup/fsremote`: backups in a directory, e.g. on a mounted remote filesystem.
use std::any::Any;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;

use anyhow::{Context, Result, bail};
use vm_runtime::{fatalf, infof, panicf};

use crate::common::{OriginFs, Part, RemoteFs};
use crate::filepath::join;
use crate::fscommon::{calc_md5, ignore_path, list_files, mkdir_all_for, remove_empty_dirs};

/// Remote filesystem.
///
/// Backups are uploaded there.
/// Data is downloaded from there during restore.
pub struct Fs {
    /// A path to remote directory with backup data, without a trailing slash.
    pub dir: String,
}

/// Returns human-readable string representation for fs.
impl std::fmt::Display for Fs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fsremote {:?}", self.dir)
    }
}

impl Fs {
    fn path(&self, p: &Part) -> String {
        join(&p.local_path(&self.dir), &p.remote_name())
    }

    fn check_inside_dir(&self, p: &Part) {
        if !p.is_local_path_inside_dir(&self.dir) {
            fatalf!("BUG: part file {} would be written outside storage directory {}", p.path, self.dir);
        }
    }
}

/// Copies `r` to the new file at `path` and syncs it. Removes the file on failure.
fn write_file(path: &str, r: &mut dyn Read) -> io::Result<u64> {
    let mut write = || {
        let mut w = File::create(path)?;
        let n = copy(r, &mut w)?;
        w.sync_all()?;
        Ok(n)
    };
    write().inspect_err(|_| drop(fs::remove_file(path)))
}

/// [`io::copy`] with a bigger buffer.
fn copy(r: &mut dyn Read, w: &mut dyn Write) -> io::Result<u64> {
    let mut buf = vec![0; 256 * 1024];
    let mut total = 0;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        w.write_all(&buf[..n])?;
        total += n as u64;
    }
}

impl OriginFs for Fs {
    fn must_stop(&self) {}

    fn list_parts(&self) -> Result<Vec<Part>> {
        match fs::metadata(&self.dir) {
            // Return empty part list for non-existing directory.
            // The directory will be created later.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            result => result.with_context(|| format!("stat {}", self.dir))?,
        };
        let mut parts = Vec::new();
        let prefix = format!("{}/", self.dir.trim_end_matches('/'));
        for file in list_files(&self.dir)? {
            let Some(remote_path) = file.strip_prefix(&prefix) else {
                panicf!("BUG: unexpected prefix for file {:?}; want {:?}", file, prefix)
            };
            if ignore_path(&file) {
                continue;
            }
            let Some(mut p) = Part::parse_from_remote_path(remote_path) else {
                infof!("skipping unknown file {}", file);
                continue;
            };
            // Check for correct part size.
            let info =
                fs::metadata(&file).with_context(|| format!("cannot stat file {file:?} for part {:?}", p.path))?;
            p.actual_size = info.len();
            if p.is_mutable() {
                p.md5 = calc_md5(&file)?;
            }
            parts.push(p);
        }
        Ok(parts)
    }

    fn as_remote(&self) -> Option<&dyn RemoteFs> {
        Some(self)
    }
}

impl RemoteFs for Fs {
    fn delete_part(&self, p: &Part) -> Result<()> {
        let path = self.path(p);
        fs::remove_file(&path).with_context(|| format!("cannot remove {path:?}"))
    }

    fn remove_empty_dirs(&self) -> Result<()> {
        remove_empty_dirs(&self.dir)
    }

    fn copy_part(&self, src: &dyn OriginFs, p: &Part) -> Result<()> {
        let Some(src) = (src as &dyn Any).downcast_ref::<Fs>() else {
            bail!("cannot perform server-side copying from {src} to {self}: both of them must be fsremote");
        };
        self.check_inside_dir(p);
        let (src_path, dst_path) = (src.path(p), self.path(p));
        mkdir_all_for(&dst_path)?;
        if fs::hard_link(&src_path, &dst_path).is_ok() {
            // There is no need in fsync for dst_path, since its contents must be already synced at src_path.
            return Ok(());
        }
        // Cannot create hardlink. Just copy file contents.
        let mut src_file = File::open(&src_path).with_context(|| format!("cannot open source file {src_path:?}"))?;
        let n = write_file(&dst_path, &mut src_file)
            .with_context(|| format!("cannot copy {src_path:?} to {dst_path:?}"))?;
        if n != p.size {
            let _ = fs::remove_file(&dst_path);
            let want = p.size;
            bail!(
                "unexpected number of bytes copied from {src_path:?} to {dst_path:?}; got {n} bytes; want {want} bytes"
            );
        }
        Ok(())
    }

    fn download_part(&self, p: &Part, w: &mut dyn Write) -> Result<()> {
        let path = self.path(p);
        let mut r = File::open(&path).with_context(|| format!("open {path}"))?;
        let n = copy(&mut r, w).with_context(|| format!("cannot download data from {path:?}"))?;
        if n != p.size {
            bail!("wrong data size downloaded from {path:?}; got {n} bytes; want {} bytes", p.size);
        }
        Ok(())
    }

    fn upload_part(&self, p: &Part, r: &mut dyn Read) -> Result<()> {
        self.check_inside_dir(p);
        let path = self.path(p);
        mkdir_all_for(&path)?;
        let n = write_file(&path, r).with_context(|| format!("cannot upload data to {path:?}"))?;
        if n != p.size {
            let _ = fs::remove_file(&path);
            bail!("wrong data size uploaded to {path:?}; got {n} bytes; want {} bytes", p.size);
        }
        Ok(())
    }

    /// Does nothing if the file doesn't exist.
    fn delete_file(&self, file_path: &str) -> Result<()> {
        let path = join(&self.dir, file_path);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e).with_context(|| format!("cannot remove {path:?}")),
            _ => Ok(()),
        }
    }

    /// The file is overwritten if it exists.
    fn create_file(&self, file_path: &str, data: &[u8]) -> Result<()> {
        let path = join(&self.dir, file_path);
        mkdir_all_for(&path)?;
        let open = || OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path);
        open()
            .and_then(|mut f| f.write_all(data))
            .with_context(|| format!("cannot write {} bytes to {path:?}", data.len()))
    }

    fn has_file(&self, file_path: &str) -> Result<bool> {
        let path = join(&self.dir, file_path);
        match fs::metadata(&path) {
            Ok(info) if info.is_dir() => bail!("{path:?} is directory, while file is needed"),
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("cannot stat {path:?}")),
        }
    }

    fn read_file(&self, file_path: &str) -> Result<Vec<u8>> {
        let path = join(&self.dir, file_path);
        fs::read(&path).with_context(|| format!("open {path}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_parts_and_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().display();
        let (a, b) = (Fs { dir: format!("{dir}/a") }, Fs { dir: format!("{dir}/b") });
        assert!(a.list_parts().unwrap().is_empty());
        let p = Part { path: "x/parts.json".into(), file_size: 3, size: 3, ..Part::default() };
        a.upload_part(&p, &mut &b"abc"[..]).unwrap();
        assert!(a.upload_part(&Part { path: "y".into(), ..p.clone() }, &mut &b"ab"[..]).is_err());
        b.copy_part(&a, &p).unwrap();
        a.create_file("backup_complete.ignore", b"").unwrap();
        a.create_file("unknown", b"").unwrap();
        for fs in [&a, &b] {
            let parts = fs.list_parts().unwrap();
            assert_eq!(parts.len(), 1);
            assert_eq!((parts[0].actual_size, parts[0].md5.len()), (3, 16));
        }
        let mut out = Vec::new();
        b.download_part(&p, &mut out).unwrap();
        assert_eq!(out, b"abc");
        assert!(a.has_file("unknown").unwrap() && !b.has_file("unknown").unwrap());
        assert!(a.has_file("x").is_err());
        a.delete_file("unknown").unwrap();
        a.delete_file("unknown").unwrap();
        b.delete_part(&p).unwrap();
        b.remove_empty_dirs().unwrap();
        assert!(!fs::exists(&b.dir).unwrap());
    }
}
