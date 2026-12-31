//! `lib/backup/fscommon`: listing of local files and removal of empty directories.
use std::fs::{self, DirEntry, FileType};
use std::io::{self, ErrorKind};

use anyhow::{Context, Result, bail};
use esm_runtime::appmetrics::UNCLEAN_SHUTDOWN_MARKER_FILENAME;
use esm_runtime::infof;
use esm_util::backupnames;

use crate::filepath::{clean, join};

/// Deeper trees are rejected; they come from symlinks which point to a parent directory.
const MAX_DEPTH: usize = 100;

/// What a symlink finally points to.
enum Target {
    Nowhere,
    Dir(String),
    File,
}

fn resolve_symlink(path: &str) -> Result<Target> {
    // All the symlinks on the way are followed, so the result is either a file or a directory.
    let real = match fs::canonicalize(path) {
        Ok(p) => clean(&without_verbatim_prefix(utf8(p.into_os_string())?)),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Target::Nowhere),
        // ERROR_INVALID_NAME
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(123) => return Ok(Target::Nowhere),
        Err(e) => bail!("cannot resolve symlink {path:?}: {e}"),
    };
    let info = fs::metadata(&real).with_context(|| format!("cannot stat {real:?} from symlink {path:?}"))?;
    Ok(if info.is_dir() { Target::Dir(real) } else { Target::File })
}

/// Paths with this prefix of Windows, which `canonicalize` adds, can't have slashes.
fn without_verbatim_prefix(path: String) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => path.strip_prefix(r"\\?\").map_or(path.clone(), str::to_owned),
    }
}

/// Names of parts are strings in the object storages.
fn utf8(name: std::ffi::OsString) -> Result<String> {
    name.into_string().map_err(|name| anyhow::anyhow!("the file name {name:?} isn't valid UTF-8"))
}

fn read_dir(dir: &str) -> Result<Vec<(String, FileType)>> {
    let entry = |e: io::Result<DirEntry>| -> Result<_> {
        let e = e?;
        let file_type = e.file_type()?;
        Ok((utf8(e.file_name())?, file_type))
    };
    let entries = fs::read_dir(dir).with_context(|| format!("cannot open directory {dir:?}"))?;
    entries.map(entry).collect::<Result<_>>().with_context(|| format!("cannot read directory contents in {dir:?}"))
}

/// Returns paths to all the files from local `dir`.
///
/// All the paths have the `dir` prefix.
pub fn list_files(dir: &str) -> Result<Vec<String>> {
    let mut files = Vec::new();
    append_files(&mut files, dir, 0)?;
    Ok(files)
}

fn append_files(dst: &mut Vec<String>, dir: &str, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        bail!("too deep directory {dir:?}; does it contain a symlink to its parent?");
    }
    for (name, file_type) in read_dir(dir)? {
        if is_special_file(&name) {
            // Do not take into account special files.
            continue;
        }
        let path = join(dir, &name);
        if file_type.is_dir() {
            append_files(dst, &path, depth + 1).with_context(|| format!("cannot append files {path:?}"))?;
            continue;
        }
        if !file_type.is_symlink() {
            dst.push(path);
            continue;
        }
        match resolve_symlink(&path)? {
            // Skip symlink that points to nowhere.
            Target::Nowhere => {}
            Target::File => dst.push(path),
            Target::Dir(real) => {
                let start = dst.len();
                append_files(dst, &real, depth + 1)
                    .with_context(|| format!("cannot list files at {real:?} from symlink {path:?}"))?;
                let prefix = format!("{}/", real.trim_end_matches('/'));
                for file in &mut dst[start..] {
                    let Some(rest) = file.strip_prefix(&prefix) else {
                        bail!("unexpected prefix for path {file:?}; want {prefix:?}");
                    };
                    *file = join(&path, rest);
                }
            }
        }
    }
    Ok(())
}

fn is_special_file(name: &str) -> bool {
    matches!(
        name,
        "flock.lock"
            | UNCLEAN_SHUTDOWN_MARKER_FILENAME
            | backupnames::RESTORE_IN_PROGRESS_FILENAME
            | backupnames::RESTORE_MARK_FILE_NAME
    ) || name.ends_with(".tmp")
}

/// Recursively removes empty directories under the given `dir`, including itself.
pub fn remove_empty_dirs(dir: &str) -> Result<()> {
    remove_if_empty(dir, 0).map(drop)
}

/// Returns true if `dir` was empty.
fn remove_if_empty(dir: &str, depth: usize) -> Result<bool> {
    if depth > MAX_DEPTH {
        bail!("too deep directory {dir:?}; does it contain a symlink to its parent?");
    }
    if fs::symlink_metadata(dir).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        return Ok(true);
    }
    let mut is_empty = true;
    for (name, file_type) in read_dir(dir)? {
        let path = join(dir, &name);
        if file_type.is_dir() {
            is_empty &=
                remove_if_empty(&path, depth + 1).with_context(|| format!("cannot remove empty dirs {path:?}"))?;
            continue;
        }
        if !file_type.is_symlink() {
            // is_special_file is not suitable here, because the root directory must be considered not empty with
            // the markers of the restore in progress, i.e. they are not allowed to be removed by this function.
            is_empty &= name == "flock.lock";
            continue;
        }
        match resolve_symlink(&path)? {
            Target::Nowhere => {
                infof!("removing broken symlink {:?}", path);
                esm_fs::fs::remove_file_or_link(&path).with_context(|| format!("cannot remove {path:?}"))?;
            }
            Target::File => is_empty = false,
            Target::Dir(real) => {
                let is_target_empty = remove_if_empty(&real, depth + 1)
                    .with_context(|| format!("cannot list files at {real:?} from symlink {path:?}"))?;
                if is_target_empty {
                    infof!("removing symlink that points to empty dir {:?}", path);
                    esm_fs::fs::remove_file_or_link(&path).with_context(|| format!("cannot remove {path:?}"))?;
                } else {
                    is_empty = false;
                }
            }
        }
    }
    if is_empty {
        // The dir may contain special files such as flock.lock, which must be ignored.
        fs::remove_dir_all(dir).with_context(|| format!("cannot remove {dir:?}"))?;
    }
    Ok(is_empty)
}

/// Returns true if the given `path` must be ignored.
pub fn ignore_path(path: &str) -> bool {
    path.ends_with(".ignore")
}

/// The md5 sum of the file at `path`.
pub(crate) fn calc_md5(path: &str) -> Result<Vec<u8>> {
    use md5::Digest;
    let mut f = fs::File::open(path).with_context(|| format!("cannot open {path:?} for hashing"))?;
    let mut h = md5::Md5::new();
    io::copy(&mut f, &mut h).with_context(|| format!("cannot read {path:?} for hashing"))?;
    Ok(h.finalize().to_vec())
}

/// Creates the directory of the file at `file_path` with its parents.
pub(crate) fn mkdir_all_for(file_path: &str) -> Result<()> {
    let dir = crate::filepath::dir(file_path);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(&dir).with_context(|| format!("cannot create directory {dir:?}"))
}

#[cfg(test)]
mod tests {
    use esm_testutil::symlink;

    use super::*;

    fn write(path: String) {
        mkdir_all_for(&path).unwrap();
        fs::write(path, "x").unwrap();
    }

    #[test]
    fn verbatim_prefixes() {
        for (path, want) in [(r"\\?\C:\a", r"C:\a"), (r"\\?\UNC\server\share\a", r"\\server\share\a"), ("/a", "/a")] {
            assert_eq!(without_verbatim_prefix(path.to_owned()), want);
        }
    }

    #[test]
    fn lists_files_behind_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, other) = (join(&tmp.path().display().to_string(), "a"), join(&tmp.path().display().to_string(), "b"));
        for name in ["x", "d/y", "flock.lock", "restore-in-progress", "z.tmp", ".vm_app_running"] {
            write(format!("{dir}/{name}"));
        }
        write(format!("{other}/sub/z"));
        symlink(&other, format!("{dir}/link")).unwrap();
        symlink(format!("{dir}/link"), format!("{dir}/link2")).unwrap();
        symlink(format!("{other}/sub/z"), format!("{dir}/file")).unwrap();
        symlink("/nonexistent", format!("{dir}/broken")).unwrap();
        let mut files = list_files(&dir).unwrap();
        files.sort();
        let want = ["d/y", "file", "link/sub/z", "link2/sub/z", "x"].map(|n| format!("{dir}/{n}"));
        assert_eq!(files, want);

        symlink(&dir, format!("{dir}/d/loop")).unwrap();
        assert!(format!("{:#}", list_files(&dir).unwrap_err()).contains("too deep directory"));
        assert!(list_files("/nonexistent").is_err());
    }

    #[test]
    fn removes_only_empty_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, other) = (join(&tmp.path().display().to_string(), "a"), join(&tmp.path().display().to_string(), "b"));
        write(format!("{dir}/kept/x"));
        write(format!("{dir}/empty/flock.lock"));
        fs::create_dir_all(format!("{dir}/empty/1/2")).unwrap();
        fs::create_dir_all(format!("{other}/1")).unwrap();
        symlink(&other, format!("{dir}/link")).unwrap();
        symlink("/nonexistent", format!("{dir}/broken")).unwrap();
        remove_empty_dirs(&dir).unwrap();
        let names: Vec<_> = read_dir(&dir).unwrap().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["kept"]);
        assert!(!fs::exists(&other).unwrap());

        fs::remove_file(format!("{dir}/kept/x")).unwrap();
        remove_empty_dirs(&dir).unwrap();
        assert!(!fs::exists(&dir).unwrap());
        remove_empty_dirs(&dir).unwrap();
    }
}
