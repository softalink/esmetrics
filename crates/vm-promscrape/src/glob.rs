//! Go's `filepath.Glob` and `filepath.Match`, for `file_sd_configs` and `scrape_config_files`.
use anyhow::{Result, bail};

const BAD_PATTERN: &str = "syntax error in pattern";

/// One element of a character class: a possibly escaped character.
fn class_char(p: &mut std::str::Chars) -> Result<char> {
    match p.next() {
        None | Some('-' | ']') => bail!(BAD_PATTERN),
        Some('\\') => p.next().ok_or_else(|| anyhow::anyhow!(BAD_PATTERN)),
        Some(c) => Ok(c),
    }
}

/// Matches a `[...]` class after its `[` against `c`.
fn match_class(p: &mut std::str::Chars, c: char) -> Result<bool> {
    let negated = p.as_str().starts_with('^');
    if negated {
        p.next();
    }
    let mut matched = false;
    let mut ranges = 0;
    loop {
        if ranges > 0 && p.as_str().starts_with(']') {
            p.next();
            return Ok(matched != negated);
        }
        let lo = class_char(p)?;
        let mut hi = lo;
        if p.as_str().starts_with('-') {
            p.next();
            hi = class_char(p)?;
        }
        matched |= lo <= c && c <= hi;
        ranges += 1;
    }
}

/// Whether the file name matches the pattern of one path component.
fn matches(pattern: &str, name: &str) -> Result<bool> {
    let mut p = pattern.chars();
    let mut n = name.chars();
    // Where to continue after the last `*` if the rest doesn't match.
    let mut backtrack: Option<(&str, &str)> = None;
    loop {
        let (p_rest, n_rest) = (p.as_str(), n.as_str());
        let step = match p.next() {
            Some('*') => {
                backtrack = Some((p.as_str(), n_rest));
                continue;
            }
            None if n_rest.is_empty() => return Ok(true),
            None => false,
            Some(pc) => match n.next() {
                None => false,
                Some(nc) => match pc {
                    '?' => true,
                    '[' => match_class(&mut p, nc)?,
                    '\\' => p.next().ok_or_else(|| anyhow::anyhow!(BAD_PATTERN))? == nc,
                    _ => pc == nc,
                },
            },
        };
        if step {
            continue;
        }
        let Some((after_star, star_name)) = backtrack else { return Ok(false) };
        let mut rest = star_name.chars();
        if rest.next().is_none() {
            let _ = p_rest;
            return Ok(false);
        }
        backtrack = Some((after_star, rest.as_str()));
        p = after_star.chars();
        n = rest.as_str().chars();
    }
}

fn has_meta(path: &str) -> bool {
    path.contains(['*', '?', '[', '\\'])
}

/// The sorted paths matching `pattern`.
pub(crate) fn glob(pattern: &str) -> Result<Vec<String>> {
    if cfg!(windows) {
        // A backslash separates directories there, so it can't escape anything.
        let paths = glob_slash(&pattern.replace('\\', "/"))?;
        return Ok(paths.into_iter().map(|p| p.replace('/', "\\")).collect());
    }
    glob_slash(pattern)
}

/// The same for paths whose directories are separated by slashes.
fn glob_slash(pattern: &str) -> Result<Vec<String>> {
    if !has_meta(pattern) {
        return Ok(std::fs::symlink_metadata(pattern).map(|_| vec![pattern.to_owned()]).unwrap_or_default());
    }
    let (dir, file) = pattern.rfind('/').map_or(("", pattern), |n| (&pattern[..n + 1], &pattern[n + 1..]));
    // `C:` without the slash is the current directory of the drive.
    let is_root = dir.len() <= 1 || cfg!(windows) && dir.ends_with(":/");
    let trimmed = if is_root { dir } else { &dir[..dir.len() - 1] };
    let dirs = if has_meta(trimmed) { glob_slash(trimmed)? } else { vec![trimmed.to_owned()] };
    let mut out = Vec::new();
    for d in dirs {
        matches(file, "")?;
        let Ok(entries) = std::fs::read_dir(if d.is_empty() { "." } else { d.as_str() }) else { continue };
        let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        for name in names {
            if matches(file, &name)? {
                let sep = if d.is_empty() || d.ends_with('/') { "" } else { "/" };
                out.push(format!("{d}{sep}{name}"));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_like_go() {
        for (p, n, want) in [
            ("file_sd_*.yml", "file_sd_1.yml", true),
            ("*.yml", "a.json", false),
            ("a*b*c", "aXXbYYc", true),
            ("a?c", "abc", true),
            ("[a-c]x", "bx", true),
            ("[^a-c]x", "bx", false),
            ("\\*", "*", true),
            ("*", "", true),
        ] {
            assert_eq!(matches(p, n).unwrap(), want, "{p} {n}");
        }
        assert!(matches("[", "a").is_err());
    }
}
