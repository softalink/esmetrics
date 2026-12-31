use std::io;
use std::path::Path;

/// Creates a symlink to `target` at `link`. `target` may be missing.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let link = link.as_ref();
        // Relative targets start at the directory of the link.
        let absolute = link.parent().unwrap_or(Path::new("")).join(&target);
        if absolute.is_dir() { symlink_dir(target, link) } else { symlink_file(target, link) }
    }
}
