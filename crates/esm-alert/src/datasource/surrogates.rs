//! Escapes of UTF-16 surrogates in JSON which don't form a pair. They stand for no character, and `serde_json`
//! rejects them, while the parsers of Go accept them.
use std::borrow::Cow;

/// How to treat unpaired surrogates.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Unpaired {
    /// Replace each one by U+FFFD, as `encoding/json` does.
    Replace,
    /// Keep the text of the escape, such as `\ud800`, as `fastjson` does.
    Keep,
}

/// The code of the escape `\uXXXX` at the start of `s`.
fn unicode_escape(s: &str) -> Option<u32> {
    let digits = s.strip_prefix("\\u")?.get(..4)?;
    digits.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u32::from_str_radix(digits, 16).ok()).flatten()
}

const ESCAPE_LEN: usize = 6;

/// Rewrites the unpaired surrogates in the strings of `json`.
pub(super) fn fix_unpaired(json: &str, unpaired: Unpaired) -> Cow<'_, str> {
    let (mut out, mut done, mut pos) = (String::new(), 0, 0);
    while let Some(n) = json[pos..].find('\\') {
        let start = pos + n;
        let rest = &json[start..];
        let Some(code) = unicode_escape(rest) else {
            // An escape of one character, which may be a backslash.
            pos = start + 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            continue;
        };
        pos = start + ESCAPE_LEN;
        if !(0xd800..0xe000).contains(&code) {
            continue;
        }
        let next = unicode_escape(&json[pos..]);
        if code < 0xdc00 && next.is_some_and(|c| (0xdc00..0xe000).contains(&c)) {
            pos += ESCAPE_LEN;
            continue;
        }
        out.push_str(&json[done..start]);
        match (unpaired, next) {
            (Unpaired::Keep, None) => {
                out.push('\\');
                out.push_str(&json[start..pos]);
            }
            // `fastjson` takes any two escapes for a pair.
            (Unpaired::Keep, Some(_)) => {
                out.push_str("\\ufffd");
                pos += ESCAPE_LEN;
            }
            (Unpaired::Replace, _) => out.push_str("\\ufffd"),
        }
        done = pos;
    }
    if done == 0 {
        return Cow::Borrowed(json);
    }
    out.push_str(&json[done..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpaired_surrogates() {
        for (json, replaced, kept) in [
            (r#""plain \n""#, r#""plain \n""#, r#""plain \n""#),
            (r#""\ud83d\ude00 \u00e9""#, r#""\ud83d\ude00 \u00e9""#, r#""\ud83d\ude00 \u00e9""#),
            (r#""a\ud800b""#, r#""a\ufffdb""#, r#""a\\ud800b""#),
            (r#""\uDC00""#, r#""\ufffd""#, r#""\\uDC00""#),
            (r#""\ud800\u0041""#, r#""\ufffd\u0041""#, r#""\ufffd""#),
            (r#""\ud800\ud83d\ude00""#, r#""\ufffd\ud83d\ude00""#, r#""\ufffd\\ude00""#),
            // An escaped backslash before a `u`.
            (r#""\\ud800""#, r#""\\ud800""#, r#""\\ud800""#),
            // Invalid in any case.
            (r#""\ud8"#, r#""\ud8"#, r#""\ud8"#),
            ("\\", "\\", "\\"),
        ] {
            assert_eq!(fix_unpaired(json, Unpaired::Replace), replaced);
            assert_eq!(fix_unpaired(json, Unpaired::Keep), kept);
        }
    }
}
