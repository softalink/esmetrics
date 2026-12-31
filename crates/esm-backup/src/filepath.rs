//! The lexical functions of Go's `path/filepath`.
//!
//! `std::path::Path::join` keeps `..` and lets an absolute second path replace the first one, so the check
//! whether a part stays inside of a directory and the opened path must both come from here.

use esm_util::pathutil::split_volume;

/// On Windows all the results have slashes instead of backslashes, which the system accepts, too.
fn to_slash(path: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) { path.replace('\\', "/").into() } else { path.into() }
}

/// `filepath.IsAbs`.
pub fn is_abs(path: &str) -> bool {
    let path = to_slash(path);
    let (volume, rest) = split_volume(&path);
    // The root of a share may lack its slash.
    volume.starts_with("//") || (cfg!(not(windows)) || !volume.is_empty()) && rest.starts_with('/')
}

/// `filepath.Clean`.
pub fn clean(path: &str) -> String {
    let path = to_slash(path);
    let (volume, path) = split_volume(&path);
    let rooted = path.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for elem in path.split('/') {
        match elem {
            "" | "." => {}
            ".." if out.last().is_some_and(|e| *e != "..") => {
                out.pop();
            }
            ".." if rooted => {}
            _ => out.push(elem),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("{volume}/{joined}"),
        (false, true) if volume.starts_with("//") => volume.to_owned(),
        (false, true) => format!("{volume}."),
        (false, false) => format!("{volume}{joined}"),
    }
}

/// `filepath.Join` of two elements.
pub fn join(dir: &str, path: &str) -> String {
    match (dir, path) {
        ("", "") => String::new(),
        ("", p) => clean(p),
        (d, "") => clean(d),
        (d, p) => clean(&format!("{d}/{p}")),
    }
}

/// `filepath.Dir`.
pub(crate) fn dir(path: &str) -> String {
    let path = to_slash(path);
    clean(&path[..path.rfind('/').map_or(0, |n| n + 1)])
}

/// `filepath.Base`.
pub fn base(path: &str) -> &str {
    let is_separator = |c| c == '/' || cfg!(windows) && c == '\\';
    let trimmed = path.trim_end_matches(is_separator);
    match (path, trimmed) {
        ("", _) => ".",
        (_, "") => "/",
        (_, p) => p.rsplit(is_separator).next().unwrap_or(p),
    }
}

/// `filepath.Abs`.
pub fn abs(path: &str) -> std::io::Result<String> {
    if is_abs(path) {
        return Ok(clean(path));
    }
    Ok(join(&std::env::current_dir()?.to_string_lossy(), path))
}

/// Names of files differ only in case on Windows.
fn is_same_name(a: &str, b: &str) -> bool {
    a == b || cfg!(windows) && a.to_lowercase() == b.to_lowercase()
}

/// `filepath.Rel`; `None` if `target` can't be made relative to `base`.
pub fn rel(base: &str, target: &str) -> Option<String> {
    let (base, target) = (clean(base), clean(target));
    if is_same_name(&base, &target) {
        return Some(".".to_owned());
    }
    // The root of a share may lack its slash.
    let split = |path| match split_volume(path) {
        (volume, "") if volume.starts_with("//") => (volume, "/"),
        parts => parts,
    };
    let ((base_volume, base), (target_volume, target)) = (split(&base), split(&target));
    if base.starts_with('/') != target.starts_with('/') || !base_volume.eq_ignore_ascii_case(target_volume) {
        return None;
    }
    let elems = |p: &str| p.split('/').filter(|e| !e.is_empty() && *e != ".").map(str::to_owned).collect::<Vec<_>>();
    let (base, target) = (elems(base), elems(target));
    let common = base.iter().zip(&target).take_while(|(a, b)| is_same_name(a, b)).count();
    if base[common..].iter().any(|e| e == "..") {
        return None;
    }
    let up = base[common..].iter().map(|_| "..");
    let path = up.chain(target[common..].iter().map(String::as_str)).collect::<Vec<_>>().join("/");
    Some(if path.is_empty() { ".".to_owned() } else { path })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn volumes() {
        for (path, want) in [
            (r"C:\a\..\b\", "C:/b"),
            (r"C:\..", "C:/"),
            ("C:", "C:."),
            ("C:a/..", "C:."),
            (r"\\server\share\a\..\..\b", "//server/share/b"),
            (r"a\..\..\b", "../b"),
            (r"\\server\share", "//server/share"),
        ] {
            assert_eq!(clean(path), want, "{path:?}");
        }
        assert!(is_abs(r"C:\a") && is_abs("C:/") && is_abs(r"\\server\share\a") && is_abs(r"\\server\share"));
        assert!(!is_abs(r"\a") && !is_abs("C:a") && !is_abs("a"));
        assert_eq!(join(r"C:\a", r"..\..\b"), "C:/b");
        assert_eq!((base(r"C:\a\b\"), dir(r"C:\a\b")), ("b", "C:/a".to_owned()));
        assert_eq!(rel(r"C:\a", r"c:\a\b\c").as_deref(), Some("b/c"));
        assert_eq!(rel(r"C:\a", r"D:\a"), None);
        assert_eq!(rel(r"\\server\share", r"\\server\share\a").as_deref(), Some("a"));
        assert_eq!(rel(r"\\server\share", r"\\server\share\").as_deref(), Some("."));
        assert_eq!(rel(r"C:\Data", r"C:\data\x").as_deref(), Some("x"));
        assert_eq!(rel(r"C:\Data", r"C:\data").as_deref(), Some("."));
    }

    // The expected values come from Go.
    #[test]
    fn clean_like_go() {
        for (path, want) in [
            ("", "."),
            ("/", "/"),
            ("//", "/"),
            ("/..", "/"),
            ("/../a", "/a"),
            ("..", ".."),
            ("../..", "../.."),
            ("a/..", "."),
            ("a/../..", ".."),
            ("a/./b//c/", "a/b/c"),
            ("../a/../b", "../b"),
        ] {
            assert_eq!(clean(path), want, "{path:?}");
        }
    }

    #[test]
    fn join_dir_base_like_go() {
        assert_eq!(join("/a", "/b"), "/a/b");
        assert_eq!(join("/a", "../b"), "/b");
        assert_eq!(join("", ""), "");
        assert_eq!(join("a", ""), "a");
        assert_eq!(dir("/a/b"), "/a");
        assert_eq!(dir("/a"), "/");
        assert_eq!(dir("a"), ".");
        assert_eq!(base("/a/b/"), "b");
        assert_eq!(base("/"), "/");
        assert_eq!(base(""), ".");
    }

    #[test]
    fn rel_like_go() {
        for (base, target, want) in [
            ("/a", "/a", Some(".")),
            ("/a", "/a/b/c", Some("b/c")),
            ("/a/b", "/a/c", Some("../c")),
            ("/", "/a", Some("a")),
            ("a", "/a", None),
            ("..", "a", None),
        ] {
            assert_eq!(rel(base, target).as_deref(), want, "{base:?} {target:?}");
        }
    }
}
