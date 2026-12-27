//! The lexical functions of Go's `path/filepath`.
//!
//! `std::path::Path::join` keeps `..` and lets an absolute second path replace the first one, so the check
//! whether a part stays inside of a directory and the opened path must both come from here.

/// `filepath.Clean`.
pub fn clean(path: &str) -> String {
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
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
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
    clean(&path[..path.rfind('/').map_or(0, |n| n + 1)])
}

/// `filepath.Base`.
pub fn base(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match (path, trimmed) {
        ("", _) => ".",
        (_, "") => "/",
        (_, p) => p.rsplit('/').next().unwrap_or(p),
    }
}

/// `filepath.Abs`.
pub fn abs(path: &str) -> std::io::Result<String> {
    if path.starts_with('/') {
        return Ok(clean(path));
    }
    Ok(join(&std::env::current_dir()?.to_string_lossy(), path))
}

/// `filepath.Rel`; `None` if `target` can't be made relative to `base`.
pub fn rel(base: &str, target: &str) -> Option<String> {
    let (base, target) = (clean(base), clean(target));
    if base == target {
        return Some(".".to_owned());
    }
    if base.starts_with('/') != target.starts_with('/') {
        return None;
    }
    let elems = |p: &str| p.split('/').filter(|e| !e.is_empty() && *e != ".").map(str::to_owned).collect::<Vec<_>>();
    let (base, target) = (elems(&base), elems(&target));
    let common = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
    if base[common..].iter().any(|e| e == "..") {
        return None;
    }
    let up = base[common..].iter().map(|_| "..");
    Some(up.chain(target[common..].iter().map(String::as_str)).collect::<Vec<_>>().join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
