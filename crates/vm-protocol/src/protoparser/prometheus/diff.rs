//! Comparison of scraped responses.
use super::{Rows, append_escaped_value, find};
use crate::arena::Arena;

/// Returns the series of `s1` missing from `s2`, as `name{labels} 0` lines.
pub fn get_rows_diff(s1: &str, s2: &str) -> String {
    let keys2 = keys(s2);
    let mut diff = Vec::new();
    let mut i2 = keys2.iter().peekable();
    for key in &keys(s1) {
        while i2.peek().is_some_and(|k| *k < key) {
            i2.next();
        }
        // A key of `s2` matches a single key of `s1`.
        if i2.next_if(|k| *k == key).is_none() {
            diff.extend_from_slice(key);
            diff.extend_from_slice(b" 0\n");
        }
    }
    String::from_utf8_lossy(&diff).into_owned()
}

/// The series of the valid lines of `s`, in the order of the sorted lines.
fn keys(s: &str) -> Vec<Vec<u8>> {
    let mut lines: Vec<&str> = s.split('\n').collect();
    lines.sort_unstable();
    let mut keys = Vec::with_capacity(lines.len());
    let mut rows = Rows::default();
    for line in lines {
        let mut scratch = Vec::new();
        let mut r: Rows<'_> = rows.recycle();
        let mut arena = Arena::new(&mut scratch, line.len());
        r.unmarshal_row(line.as_bytes(), &mut arena, false, None);
        if let Some(row) = r.iter().next() {
            let mut key = row.metric.to_vec();
            if !row.tags.is_empty() {
                key.push(b'{');
                for (i, t) in row.tags.iter().enumerate() {
                    if i > 0 {
                        key.push(b',');
                    }
                    key.extend_from_slice(t.key);
                    key.extend_from_slice(b"=\"");
                    append_escaped_value(&mut key, t.value);
                    key.push(b'"');
                }
                key.push(b'}');
            }
            keys.push(key);
        }
        rows = r.recycle();
    }
    keys
}

/// Returns true if `s1` and `s2` expose the same series; values and timestamps may differ.
pub fn are_identical_series_fast(s1: &str, s2: &str) -> bool {
    if s1 == s2 {
        return true;
    }
    let (mut s1, mut s2) = (s1.as_bytes(), s2.as_bytes());
    loop {
        if s1.is_empty() {
            return s2.is_empty();
        }
        if s2.is_empty() {
            return false;
        }
        let (n1, n2) = (find(s1, b'\n'), find(s2, b'\n'));
        if n1.is_some() != n2.is_some() {
            return false;
        }
        let mut x1 = &s1[..n1.unwrap_or(s1.len())];
        let mut x2 = &s2[..n2.unwrap_or(s2.len())];
        s1 = &s1[n1.map_or(s1.len(), |n| n + 1)..];
        s2 = &s2[n2.map_or(s2.len(), |n| n + 1)..];
        x1 = &x1[..find(x1, b'#').unwrap_or(x1.len())];
        x2 = &x2[..find(x2, b'#').unwrap_or(x2.len())];
        if !identical_line(x1, x2) {
            return false;
        }
    }
}

fn identical_line(mut x1: &[u8], mut x2: &[u8]) -> bool {
    // Skip the whitespace in front of the lines.
    while x1.first() == Some(&b' ') {
        if x2.first() != Some(&b' ') {
            return false;
        }
        x1 = &x1[1..];
        x2 = &x2[1..];
    }
    if x1.is_empty() {
        return x2.is_empty();
    }
    if x2.is_empty() {
        return false;
    }
    // Compare the metric names.
    let n = find(x1, b' ').unwrap_or(x1.len() - 1) + 1;
    if n > x2.len() || x1[..n] != x2[..n] {
        return false;
    }
    x1 = &x1[n..];
    x2 = &x2[n..];
    loop {
        let Some(n1) = find(x1, b' ') else {
            // The last part is a value or a timestamp.
            return find(x2, b' ').is_none();
        };
        if is_numeric(&x1[..n1]) {
            let Some(n2) = find(x2, b' ') else {
                return false;
            };
            if !is_numeric(&x2[..n2]) {
                return false;
            }
            x1 = &x1[n1 + 1..];
            x2 = &x2[n2 + 1..];
        } else {
            let n = n1 + 1;
            if n > x2.len() || x1[..n] != x2[..n] {
                return false;
            }
            x1 = &x1[n..];
            x2 = &x2[n..];
        }
    }
}

fn is_numeric(s: &[u8]) -> bool {
    for (i, &c) in s.iter().enumerate() {
        if c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'e' | b'E' | b'.') {
            continue;
        }
        if i == 0 && s == b"NaN" || s == b"nan" || s == b"Inf" || s == b"inf" {
            return true;
        }
        return i == 1 && (s[0] == b'-' || s[0] == b'+') && (&s[1..] == b"Inf" || &s[1..] == b"inf");
    }
    true
}
