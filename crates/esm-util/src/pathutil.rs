//! Paths as strings whose directories are separated by slashes.

/// Splits off the volume, which is empty except on Windows: `C:` or `//server/share`.
///
/// `path` must have slashes instead of backslashes.
pub fn split_volume(path: &str) -> (&str, &str) {
    if cfg!(not(windows)) {
        return ("", path);
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return path.split_at(2);
    }
    if let Some((server, rest)) = path.strip_prefix("//").and_then(|rest| rest.split_once('/')) {
        let share = rest.split('/').next().unwrap_or_default();
        if !server.is_empty() && !share.is_empty() {
            return path.split_at(2 + server.len() + 1 + share.len());
        }
    }
    ("", path)
}
