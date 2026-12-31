//! Texts with escape sequences for colors.

/// Calls `f` for all the chars of `s` and tells it whether they belong to a color sequence like `\x1b[34m`.
fn for_each_char(s: &str, mut f: impl FnMut(char, bool)) {
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let params = rest
            .strip_prefix("\x1b[")
            .map(|r| r.len() - r.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';').len());
        let len = match params {
            Some(n) if n > 0 && rest[2 + n..].starts_with('m') => n + 3,
            _ => 0,
        };
        if len == 0 {
            f(c, false);
            rest = &rest[c.len_utf8()..];
        } else {
            rest[..len].chars().for_each(|c| f(c, true));
            rest = &rest[len..];
        }
    }
}

/// The number of cells `s` takes in a terminal. All the characters which are used here take one, except control ones.
pub fn cell_count(s: &str) -> usize {
    let mut n = 0;
    for_each_char(s, |c, is_escape| n += usize::from(!is_escape && !c.is_control()));
    n
}

/// Shortens `s` to `width` cells. The color sequences are kept.
pub fn strip_string(s: &str, width: usize) -> String {
    if cell_count(s) <= width {
        return s.to_owned();
    }
    let (mut out, mut left, mut is_full) = (String::new(), width, false);
    for_each_char(s, |c, is_escape| {
        let cells = usize::from(!c.is_control());
        if is_escape {
            out.push(c);
        } else if cells <= left && !is_full {
            left -= cells;
            out.push(c);
        } else {
            is_full = true;
        }
    });
    out
}

/// Removes the color sequences.
pub fn without_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for_each_char(s, |c, is_escape| {
        if !is_escape {
            out.push(c);
        }
    });
    out
}
