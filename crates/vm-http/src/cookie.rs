//! HTTP cookies, as far as `net/http` handles them for servers.
use std::fmt;

use crate::headers::Headers;

/// Go's `validCookieValueByte`.
fn is_value_byte(b: u8) -> bool {
    (0x20..0x7f).contains(&b) && b != b'"' && b != b';' && b != b'\\'
}

/// Go's `Request.Cookie`: the value of the first valid cookie named `name`.
pub fn get<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    headers
        .values("Cookie")
        .flat_map(|line| line.split(';'))
        .map(|part| part.trim_matches([' ', '\t']))
        .map(|part| part.split_once('=').unwrap_or((part, "")))
        .filter(|(n, _)| n.trim_matches([' ', '\t']) == name)
        .map(|(_, value)| value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value))
        .find(|value| value.bytes().all(is_value_byte))
}

/// A cookie which a server sets, with `HttpOnly` and `SameSite=Lax`. Prints as the value of a `Set-Cookie` header.
#[derive(Clone, Debug)]
pub struct SetCookie<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub path: &'a str,
    /// In seconds. 0 leaves it out, and a negative value deletes the cookie.
    pub max_age: i64,
    pub secure: bool,
}

impl fmt::Display for SetCookie<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let valid: String = self.value.chars().filter(|&c| u8::try_from(c).is_ok_and(is_value_byte)).collect();
        let quote = if valid.contains([' ', ',']) { "\"" } else { "" };
        write!(f, "{}={quote}{valid}{quote}", self.name)?;
        let path: String = self.path.chars().filter(|&c| (' '..'\x7f').contains(&c) && c != ';').collect();
        if !path.is_empty() {
            write!(f, "; Path={path}")?;
        }
        if self.max_age != 0 {
            write!(f, "; Max-Age={}", self.max_age.max(0))?;
        }
        f.write_str("; HttpOnly")?;
        if self.secure {
            f.write_str("; Secure")?;
        }
        f.write_str("; SameSite=Lax")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cookies_like_go() {
        let mut h = Headers::new();
        h.add("Cookie", "a=1; b = 2;c=\"x y\"; bad=\\; d=");
        h.add("Cookie", "a=3; e=a=b; bad=ok; novalue");
        for (name, want) in [
            ("a", Some("1")),
            ("b", Some(" 2")),
            ("c", Some("x y")),
            ("d", Some("")),
            ("e", Some("a=b")),
            ("bad", Some("ok")),
            ("novalue", Some("")),
            ("missing", None),
        ] {
            assert_eq!(get(&h, name), want, "{name}");
        }
    }

    #[test]
    fn prints_cookies_like_go() {
        let c = SetCookie { name: "n", value: "v;\r\n", path: "/a;b", max_age: 600, secure: true };
        assert_eq!(c.to_string(), "n=v; Path=/ab; Max-Age=600; HttpOnly; Secure; SameSite=Lax");
        let c = SetCookie { name: "n", value: "", path: "", max_age: -1, secure: false };
        assert_eq!(c.to_string(), "n=; Max-Age=0; HttpOnly; SameSite=Lax");
    }
}
