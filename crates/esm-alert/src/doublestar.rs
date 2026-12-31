//! `FilepathGlob` of `github.com/bmatcuk/doublestar`: globs with `**` and `{a,b}`.
//! Only the behaviour is the same, the implementation is another one.
use std::path::Path;

use anyhow::{Result, bail};
use esm_util::pathutil::split_volume;

const BAD_PATTERN: &str = "syntax error in pattern";

/// The paths matching `pattern`, in the order of a directory walk. Unreadable directories are skipped.
pub fn filepath_glob(pattern: &str) -> Result<Vec<String>> {
    if pattern.is_empty() {
        return Ok(Vec::new());
    }
    // On Windows a backslash separates directories, so it can't escape anything.
    let pattern = &if cfg!(windows) { pattern.replace('\\', "/") } else { pattern.to_owned() };
    let patterns = expand_alternatives(pattern)?;
    let mut paths = Vec::new();
    for p in &patterns {
        let (volume, p) = split_volume(p);
        let components: Vec<&str> = p.split('/').filter(|c| !c.is_empty() && *c != ".").collect();
        // Report bad patterns even if no file is compared with them.
        for c in &components {
            matches(c, "")?;
        }
        let root = format!("{volume}{}", if p.starts_with('/') { "/" } else { "" });
        walk(&root, &components, &mut paths)?;
    }
    if patterns.len() > 1 {
        paths.sort();
    }
    paths.dedup();
    Ok(paths)
}

/// The position of the `}` closing the `{` in front of `s`, and those of the commas between them.
fn alternatives(s: &str) -> Option<(Vec<usize>, usize)> {
    let (mut depth, mut in_class, mut commas) = (0, false, Vec::new());
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            ']' if in_class => in_class = false,
            _ if in_class => {}
            '[' => in_class = true,
            '{' => depth += 1,
            '}' if depth == 0 => return Some((commas, i)),
            '}' => depth -= 1,
            ',' if depth == 0 => commas.push(i),
            _ => {}
        }
    }
    None
}

/// Replaces `{a,b}` by each of the alternatives.
fn expand_alternatives(pattern: &str) -> Result<Vec<String>> {
    let mut pending = vec![pattern.to_owned()];
    let mut out = Vec::new();
    while let Some(p) = pending.pop() {
        let mut chars = p.char_indices();
        let mut open = None;
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '{' => {
                    open = Some(i);
                    break;
                }
                _ => {}
            }
        }
        let Some(open) = open else {
            out.push(p);
            continue;
        };
        let (head, body) = (&p[..open], &p[open + 1..]);
        let Some((commas, close)) = alternatives(body) else { bail!(BAD_PATTERN) };
        let tail = &body[close + 1..];
        let starts = std::iter::once(0).chain(commas.iter().map(|i| i + 1));
        let ends = commas.iter().copied().chain([close]);
        let expanded: Vec<String> = starts.zip(ends).map(|(a, b)| format!("{head}{}{tail}", &body[a..b])).collect();
        pending.extend(expanded.into_iter().rev());
    }
    Ok(out)
}

fn join(dir: &str, name: &str) -> String {
    // `C:` without a slash is the current directory of the drive.
    let is_drive = cfg!(windows) && dir.len() == 2 && dir.ends_with(':');
    let separator = if dir.is_empty() || dir.ends_with('/') || is_drive { "" } else { "/" };
    format!("{dir}{separator}{name}")
}

fn sorted_names(dir: &str) -> Vec<String> {
    let entries = std::fs::read_dir(if dir.is_empty() { "." } else { dir });
    let mut names: Vec<String> =
        entries.into_iter().flatten().filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
    names.sort();
    names
}

fn has_meta(component: &str) -> bool {
    component.contains(['*', '?', '[', '\\'])
}

fn walk(path: &str, components: &[&str], out: &mut Vec<String>) -> Result<()> {
    let Some((first, rest)) = components.split_first() else {
        if Path::new(path).exists() {
            out.push(path.to_owned());
        }
        return Ok(());
    };
    if !has_meta(first) {
        let next = join(path, first);
        // `..` and the like are taken as they are.
        return if Path::new(&next).exists() { walk(&next, rest, out) } else { Ok(()) };
    }
    if *first != "**" {
        for name in sorted_names(path) {
            let next = join(path, &name);
            if matches(first, &name)? && (rest.is_empty() || Path::new(&next).is_dir()) {
                walk(&next, rest, out)?;
            }
        }
        return Ok(());
    }
    // `**` matches this directory and everything below it.
    if rest.is_empty() {
        out.push(if path.is_empty() { ".".to_owned() } else { path.to_owned() });
    } else {
        walk(path, rest, out)?;
    }
    for name in sorted_names(path) {
        let next = join(path, &name);
        if Path::new(&next).is_dir() {
            walk(&next, components, out)?;
        } else if rest.is_empty() {
            out.push(next);
        }
    }
    Ok(())
}

/// Matches the class after its `[` against `c`. Returns also what follows the class.
fn match_class(pattern: &[char], c: char) -> Result<(bool, &[char])> {
    let is_negated = matches!(pattern.first(), Some('!' | '^'));
    let mut p = &pattern[usize::from(is_negated)..];
    let mut matched = false;
    let mut is_first = true;
    let mut last: Option<char> = None;
    loop {
        let Some((&next, rest)) = p.split_first() else { bail!(BAD_PATTERN) };
        p = rest;
        // A class can start with a literal `]`.
        if next == ']' && !is_first {
            return Ok((matched != is_negated, p));
        }
        is_first = false;
        let is_range = next == '-' && last.is_some() && p.first().is_some_and(|c| *c != ']');
        let mut take = |c: char| {
            if c != '\\' {
                return Ok(c);
            }
            let Some((&escaped, rest)) = p.split_first() else { bail!(BAD_PATTERN) };
            p = rest;
            Ok(escaped)
        };
        if let (true, Some(low)) = (is_range, last) {
            let high = p[0];
            p = &p[1..];
            let high = if high == '\\' {
                let Some((&escaped, rest)) = p.split_first() else { bail!(BAD_PATTERN) };
                p = rest;
                escaped
            } else {
                high
            };
            matched |= (low..=high).contains(&c);
            last = None;
        } else {
            let single = take(next)?;
            matched |= single == c;
            last = Some(single);
        }
    }
}

/// Whether the file name matches the pattern, which has no `/`.
fn matches(pattern: &str, name: &str) -> Result<bool> {
    let (pattern, name): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut n) = (pattern.as_slice(), name.as_slice());
    // The rest of the pattern after the last `*`, and where to try it next.
    let mut star: Option<(&[char], &[char])> = None;
    let matched = loop {
        let step = match (p.first(), n.split_first()) {
            (Some('*'), _) => {
                p = &p[1..];
                star = Some((p, n));
                continue;
            }
            (None, None) => break true,
            (_, None) => break false,
            (None, Some(_)) => None,
            (Some('?'), Some((_, rest))) => Some((&p[1..], rest)),
            (Some('['), Some((c, rest))) => {
                let (is_match, after) = match_class(&p[1..], *c)?;
                is_match.then_some((after, rest))
            }
            (Some('\\'), Some((c, rest))) => match p.get(1) {
                None => bail!(BAD_PATTERN),
                Some(escaped) => (escaped == c).then_some((&p[2..], rest)),
            },
            (Some(literal), Some((c, rest))) => (literal == c).then_some((&p[1..], rest)),
        };
        if let Some(next) = step {
            (p, n) = next;
            continue;
        }
        let Some((after_star, tried)) = star else { break false };
        p = after_star;
        n = &tried[1..];
        star = Some((after_star, n));
    };
    // Check what wasn't compared.
    while let Some((c, rest)) = p.split_first() {
        p = match c {
            '\\' if rest.is_empty() => bail!(BAD_PATTERN),
            '\\' => &rest[1..],
            '[' => match_class(rest, '\0')?.1,
            _ => rest,
        };
    }
    Ok(matched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_names() {
        for (pattern, name, want) in [
            ("a*b*c", "aXXbYYc", true),
            ("*.rules", "a.rule", false),
            ("a?c", "abc", true),
            ("[a-c]x", "bx", true),
            ("[!a-c]x", "bx", false),
            ("[]a]", "]", true),
            (r"\*", "*", true),
            ("*", "", true),
        ] {
            assert_eq!(matches(pattern, name).unwrap(), want, "{pattern} {name}");
        }
        for pattern in ["[", "a[b", r"a\", "[a-"] {
            assert!(matches(pattern, "x").is_err(), "{pattern}");
        }
        assert!(filepath_glob("{a,b").is_err());
    }

    #[test]
    fn finds_files() {
        let glob = |p: &str| filepath_glob(p).unwrap();
        let (bad, good) = ("templates/other/nested/bad0-test.tpl", "templates/other/nested/good0-test.tpl");
        let test = "templates/test/good0-test.tpl";
        assert_eq!(glob("templates/**/*.tpl"), [bad, good, test]);
        assert_eq!(glob("./templates/{test,other/*}/good*"), [good, test]);
        assert_eq!(glob("templates/other/**"), ["templates/other", "templates/other/nested", bad, good]);
        assert_eq!(glob(test), [test]);
        assert!(glob("templates/absent/*").is_empty() && glob("absent").is_empty() && glob("").is_empty());
    }
}
