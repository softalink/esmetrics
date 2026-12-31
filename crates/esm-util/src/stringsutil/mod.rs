//! `lib/stringsutil`.
mod less_natural;

pub use less_natural::less_natural;

/// Returns JSON-quoted `s`, escaping like `quicktemplate.AppendJSONString`.
pub fn json_string(s: &str) -> String {
    let mut dst = String::with_capacity(s.len() + 2);
    append_json_string(&mut dst, s, true);
    dst
}

/// Appends JSON-encoded `s` to `dst`, wrapping it into double quotes if `add_quotes` is set.
pub fn append_json_string(dst: &mut String, s: &str, add_quotes: bool) {
    if add_quotes {
        dst.push('"');
    }
    let mut start = 0;
    for (i, c) in s.bytes().enumerate() {
        let escaped = match c {
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x08 => "\\b",
            0x0c => "\\f",
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'<' => "\\u003c",
            b'\'' => "\\u0027",
            0..0x20 => "",
            _ => continue,
        };
        // Only ASCII bytes are matched above, so `i` is a char boundary.
        dst.push_str(&s[start..i]);
        if escaped.is_empty() {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            dst.push_str("\\u00");
            dst.push(char::from(HEX[usize::from(c >> 4)]));
            dst.push(char::from(HEX[usize::from(c & 0xf)]));
        } else {
            dst.push_str(escaped);
        }
        start = i + 1;
    }
    dst.push_str(&s[start..]);
    if add_quotes {
        dst.push('"');
    }
}

/// Limits the length of `s` to `max_len` bytes by replacing its middle with `..`.
///
/// A multi-byte char cut in the middle is replaced with U+FFFD.
pub fn limit_string_len(s: &str, max_len: usize) -> String {
    let max_len = max_len.max(4);
    if s.len() <= max_len {
        return s.to_owned();
    }
    let n = max_len / 2 - 1;
    let b = s.as_bytes();
    let head = String::from_utf8_lossy(&b[..n]);
    let tail = String::from_utf8_lossy(&b[b.len() - n..]);
    format!("{head}..{tail}")
}

/// Appends lowercase `s` to `dst`.
pub fn append_lowercase(dst: &mut Vec<u8>, s: &str) {
    if s.is_ascii() {
        dst.extend(s.bytes().map(|c| c.to_ascii_lowercase()));
        return;
    }
    let mut buf = [0; 4];
    for c in s.chars() {
        // Go uses the simple case mapping: the only char with a longer full mapping is U+0130,
        // whose first char is the simple mapping.
        let lower = c.to_lowercase().next().unwrap_or(c);
        dst.extend_from_slice(lower.encode_utf8(&mut buf).as_bytes());
    }
}

/// Go's `%q` for a byte string that may not be valid UTF-8.
pub fn quote_bytes(s: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in s.utf8_chunks() {
        let q = format!("{}", esm_runtime::gofmt::Quoted(chunk.valid()));
        out.push_str(&q[1..q.len() - 1]);
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn json_string() {
        let f = |s: &str, expected: &str| assert_eq!(super::json_string(s), expected);
        f("", r#""""#);
        f("foo", r#""foo""#);
        f("\n\x08\x0c\t\"acЫВА'\\", r#""\n\b\f\t\"acЫВА\u0027\\""#);
    }

    #[test]
    fn limit_string_len() {
        let f = |s: &str, max_len: usize, expected: &str| assert_eq!(super::limit_string_len(s, max_len), expected);
        f("", 1, "");
        f("a", 10, "a");
        f("abc", 2, "abc");
        f("abcd", 3, "abcd");
        f("abcde", 3, "a..e");
        f("abcde", 4, "a..e");
        f("abcde", 5, "abcde");
    }

    #[test]
    fn append_lowercase() {
        let f = |s: &str, expected: &str| {
            let mut dst = Vec::new();
            super::append_lowercase(&mut dst, s);
            assert_eq!(dst, expected.as_bytes());
        };
        f("", "");
        f("foo", "foo");
        f("FOO", "foo");
        f("foo БаР baz 123", "foo бар baz 123");
    }
}
