//! Helpers for reading cgroup files.
use std::path::{Path, PathBuf};

/// Returns the cgroup sub-path from the line of `cgroup_path` containing `grep_line`, or `/`.
pub(super) fn read_cgroup_sub_path(cgroup_path: &str, grep_line: &str) -> String {
    let data = std::fs::read_to_string(cgroup_path).unwrap_or_default();
    grep_first_match(&data, grep_line, 2, ':').unwrap_or("/").to_owned()
}

/// All the directories from `sysfs_prefix/sub_path` up to `sysfs_prefix`.
pub(super) fn cgroup_dirs(sysfs_prefix: &str, sub_path: &str) -> Vec<PathBuf> {
    // Joining an absolute path would drop the prefix, hence the stripped slash.
    let relative = Path::new(sub_path.trim_start_matches('/'));
    let mut dirs: Vec<PathBuf> = relative.ancestors().map(|a| Path::new(sysfs_prefix).join(a)).collect();
    if dirs.is_empty() {
        dirs.push(sysfs_prefix.into());
    }
    dirs
}

pub(super) fn grep_first_match<'a>(data: &'a str, pattern: &str, index: usize, delimiter: char) -> Option<&'a str> {
    data.split('\n').filter(|l| l.contains(pattern)).find_map(|l| l.split(delimiter).nth(index)).map(str::trim)
}
