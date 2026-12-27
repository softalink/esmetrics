//! Keeping secrets out of logs, error texts and marshaled configs. Go prints most of these as
//! they are; hiding them is the one deliberate deviation from its texts.
use std::borrow::Cow;
use std::fmt::Write;

/// What replaces a hidden userinfo.
const MASK: &str = "xxxxx";

/// `target` with its URL userinfo and the values of secret query parameters hidden.
///
/// Works on text which doesn't parse as a URL too: everything from the scheme to the last `@` is
/// hidden, since a password may hold `/`, `?` or `#`. A plain file path is left alone.
pub fn url(target: &str) -> Cow<'_, str> {
    let start = target.find("://").map_or(0, |i| i + 3);
    let masked = match target[start..].rfind('@') {
        Some(at) if start > 0 || target[..at].contains(':') => {
            Cow::Owned(format!("{}{MASK}{}", &target[..start], &target[start + at..]))
        }
        _ => Cow::Borrowed(target),
    };
    let Some((head, rest)) = masked.split_once('?') else { return masked };
    // A `#` ends a value, but a flag may list further URLs with parameters after it.
    let tail = rest.split('#').map(|p| query_values(p, is_secret_name)).collect::<Vec<_>>().join("#");
    if tail == rest { masked } else { Cow::Owned(format!("{head}?{tail}")) }
}

/// The query string `query` with the values of the parameters whose decoded name passes
/// `is_secret` replaced by `secret`, and with the credentials of URLs in the other values hidden.
/// Everything else is kept byte for byte.
pub fn query_values(query: &str, is_secret: impl Fn(&[u8]) -> bool) -> Cow<'_, str> {
    Urls { is_secret: &is_secret_name, hidden: "secret" }.query(query, &is_secret, 0)
}

/// `value`, a query value, with the userinfo and the parameters passing `is_secret` hidden in the
/// URLs it consists of or holds, also if it is percent-encoded or if they are nested. `hidden`
/// replaces the parameters. A value without credentials is borrowed.
pub fn query_value<'a>(value: &'a str, is_secret: &dyn Fn(&[u8]) -> bool, hidden: &str) -> Cow<'a, str> {
    Urls { is_secret, hidden }.value(value, 0)
}

/// How many levels of encodings and of URLs in URLs are looked into. This bounds the time, which
/// may double with every level.
const MAX_NESTING: usize = 6;

/// Masks URLs inside of query values.
struct Urls<'f> {
    is_secret: &'f dyn Fn(&[u8]) -> bool,
    hidden: &'f str,
}

impl Urls<'_> {
    fn query<'a>(&self, query: &'a str, is_secret: &dyn Fn(&[u8]) -> bool, depth: usize) -> Cow<'a, str> {
        // `;` isn't a separator for Go, but whatever follows it may still be a secret.
        let is_separator = |c| c == '&' || c == ';';
        let mut out = String::with_capacity(query.len());
        for part in query.split_inclusive(is_separator) {
            let pair = part.strip_suffix(is_separator).unwrap_or(part);
            let named = mask_named(pair, is_secret, self.hidden);
            let name_len =
                named.split_once('=').filter(|(name, _)| !name.contains("://")).map_or(0, |(n, _)| n.len() + 1);
            out.push_str(&named[..name_len]);
            out.push_str(&self.value(&named[name_len..], depth));
            out.push_str(&part[pair.len()..]);
        }
        borrow_if_same(query, out)
    }

    fn value<'a>(&self, value: &'a str, depth: usize) -> Cow<'a, str> {
        let shown = self.urls(value, depth);
        if !has_escape(&shown) {
            return shown;
        }
        if depth >= MAX_NESTING {
            return Cow::Owned(MASK.to_owned());
        }
        let decoded = String::from_utf8_lossy(&decode(&shown)).into_owned();
        match self.value(&decoded, depth + 1) {
            Cow::Owned(masked) => Cow::Owned(escape(&masked)),
            Cow::Borrowed(_) => shown,
        }
    }

    /// Masks the URLs of a text which isn't percent-encoded as a whole.
    fn urls<'a>(&self, text: &'a str, depth: usize) -> Cow<'a, str> {
        if text.starts_with('/') {
            return self.url(text, depth);
        }
        let mut out = String::new();
        let mut done = 0;
        while let Some(n) = text[done..].find("://") {
            let separator = done + n;
            let start = done + text[done..separator].trim_end_matches(is_scheme_char).len();
            let rest = &text[separator..];
            // A quoted URL ends at its quote. A value which is a URL may hold anything.
            let len = match text[..start].chars().next_back() {
                None => None,
                Some(quote @ ('"' | '\'')) => rest.find(quote),
                Some(_) => rest.find(ends_word),
            };
            let end = len.map_or(text.len(), |n| separator + n);
            out.push_str(&text[done..start]);
            out.push_str(&self.url(&text[start..end], depth));
            done = end;
        }
        if done == 0 {
            return Cow::Borrowed(text);
        }
        out.push_str(&text[done..]);
        borrow_if_same(text, out)
    }

    fn url<'a>(&self, url: &'a str, depth: usize) -> Cow<'a, str> {
        let masked = mask_userinfo(url);
        let Some((head, tail)) = masked.split_once('?') else { return masked };
        let query = |part| {
            // The names were already looked at in raw nested URLs, and the userinfo too.
            if depth >= MAX_NESTING {
                mask_named(part, self.is_secret, self.hidden)
            } else {
                self.query(part, self.is_secret, depth + 1)
            }
        };
        let tail = tail.split('#').map(query).collect::<Vec<_>>().join("#");
        borrow_if_same(url, format!("{head}?{tail}"))
    }
}

fn borrow_if_same(original: &str, shown: String) -> Cow<'_, str> {
    if shown == original { Cow::Borrowed(original) } else { Cow::Owned(shown) }
}

fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

fn ends_word(c: char) -> bool {
    c.is_whitespace() || c == '"'
}

/// Hides the userinfo after every `://`.
fn mask_userinfo(s: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let (mut done, mut from) = (0, 0);
    // The end of the current word and its last `@`, found once per word.
    let (mut word_end, mut word_at) = (0, None);
    while let Some(n) = s[from..].find("://") {
        let start = from + n + 3;
        let is_whole = s[..start - 3].chars().all(is_scheme_char);
        if is_whole || start >= word_end {
            let end = if is_whole { None } else { s[start..].find(ends_word) };
            let end = end.map_or(s.len(), |n| start + n);
            word_at = s[start..end].rfind('@').map(|n| start + n);
            // The whole text is one word only for its first URL.
            word_end = if is_whole { 0 } else { end };
        }
        let end = if is_whole { s.len() } else { word_end };
        let end = s[start..end].find(['/', '?', '#']).map_or(end, |n| start + n);
        let authority = &s[start..end];
        // A password with `/`, `?` or `#` cuts the authority short, which leaves a port which
        // isn't a number.
        let bad_port = |port: &str| !port.ends_with(']') && !port.bytes().all(|b| b.is_ascii_digit());
        let at = match authority.rfind('@') {
            Some(n) => Some(start + n),
            None if authority.rsplit_once(':').is_some_and(|(_, port)| bad_port(port)) => {
                word_at.filter(|&at| at >= end)
            }
            None => None,
        };
        from = start;
        if let Some(at) = at.filter(|&at| at > start) {
            out.push_str(&s[done..start]);
            out.push_str(MASK);
            (done, from) = (at, at);
        }
    }
    if done == 0 {
        return Cow::Borrowed(s);
    }
    out.push_str(&s[done..]);
    borrow_if_same(s, out)
}

/// A `name=value` pair with a secret value replaced. A value may hold a further URL, as in a
/// comma-separated list of them, so its parameters are looked at too.
fn mask_named<'a>(pair: &'a str, is_secret: &dyn Fn(&[u8]) -> bool, hidden: &str) -> Cow<'a, str> {
    let mut start = 0;
    while let Some(n) = pair[start..].find('=') {
        let equals = start + n;
        let name = &pair[start..equals];
        let last_name = name.rsplit('?').next().unwrap_or(name);
        if equals + 1 < pair.len() && (is_secret(&decode(name)) || is_secret(&decode(last_name))) {
            return Cow::Owned(format!("{}{hidden}", &pair[..=equals]));
        }
        let Some(n) = pair[equals..].find('?') else { break };
        start = equals + n + 1;
    }
    Cow::Borrowed(pair)
}

/// Whether the value of a query parameter or of a form field with this name is a secret.
pub fn is_secret_name(name: &[u8]) -> bool {
    is_credential_name(&String::from_utf8_lossy(name))
}

/// Whether the value of the HTTP header `name` is a secret.
pub fn is_secret_header(name: &str) -> bool {
    is_credential_name(name)
}

/// Whether `name` names a credential. Case and the punctuation between words don't matter.
fn is_credential_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let words = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let last = words.clone().next_back().unwrap_or("");
    let joined: String = words.collect();
    let parts = [
        "token",
        "secret",
        "password",
        "passwd",
        "passphrase",
        "authkey",
        "apikey",
        "accesskey",
        "privatekey",
        "signature",
        "assertion",
        "credential",
    ];
    parts.iter().any(|p| joined.contains(p))
        || matches!(last, "pass" | "pwd" | "auth" | "authentication" | "authorization" | "cookie" | "sig")
        || matches!(joined.as_str(), "key" | "code")
}

/// Query escaping, like Go's `url.QueryEscape`.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn has_escape(s: &str) -> bool {
    s.as_bytes().windows(3).any(|w| w[0] == b'%' && w[1].is_ascii_hexdigit() && w[2].is_ascii_hexdigit())
}

/// Query unescaping; invalid escapes are left as they are.
fn decode(s: &str) -> Cow<'_, [u8]> {
    if !s.bytes().any(|b| b == b'%' || b == b'+') {
        return Cow::Borrowed(s.as_bytes());
    }
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let digit = |i: usize| tail.get(i).and_then(|&c| char::from(c).to_digit(16));
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                rest = &tail[2..];
                continue;
            }
            (b'+', ..) => out.push(b' '),
            _ => out.push(first),
        }
        rest = tail;
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_userinfo_and_secret_parameters() {
        for (input, want) in [
            ("http://u:p@h/x", "http://xxxxx@h/x"),
            ("http://token@h", "http://xxxxx@h"),
            ("http://u:p/a#b@h", "http://xxxxx@h"),
            ("u:p@h:80", "xxxxx@h:80"),
            ("/etc/a@b", "/etc/a@b"),
            ("http://h/p?x=1&auth%4Bey=s#f", "http://h/p?x=1&auth%4Bey=secret#f"),
            ("http://h/p?WebIdentityToken=s&NextToken=", "http://h/p?WebIdentityToken=secret&NextToken="),
            ("plain", "plain"),
            ("http://h/p?t=http%3A%2F%2Fu%3Ap%40h2", "http://h/p?t=http%3A%2F%2Fxxxxx%40h2"),
        ] {
            assert_eq!(url(input), want, "{input}");
        }
    }

    #[test]
    fn hides_credentials_of_urls_in_query_values() {
        let encode = |s: &str| escape(s);
        let inner = encode("http://h2/?a=1&token=S3CRET%26S3CRET");
        let twice = encode(&format!("http://h1/?u={}", encode("http://u:S3CRET@h2/x")));
        for (query, want) in [
            ("a=http://u:S3CRET@h/x&b=1", "a=http://xxxxx@h/x&b=1".to_owned()),
            ("a=http://u:S3CRET%40h/x", "a=http%3A%2F%2Fxxxxx%40h%2Fx".to_owned()),
            ("a=https%3a%2f%2fu:S3CRET@h", "a=https%3A%2F%2Fxxxxx%40h".to_owned()),
            ("a=http://u:S3CRET@h/?token=S3CRET", "a=http://xxxxx@h/?token=secret".to_owned()),
            ("a=http://h,http://u:S3CRET@h", "a=http://h,http://xxxxx@h".to_owned()),
            ("a=http%3A%2F%2Fu%3AS3CRET%2FS3CRET%40h", "a=http%3A%2F%2Fxxxxx%40h".to_owned()),
            ("a=%2Fx%3Ftoken%3DS3CRET", "a=%2Fx%3Ftoken%3Dsecret".to_owned()),
            ("http://u:S3CRET@h/?a=1", "http://xxxxx@h/?a=1".to_owned()),
            (&format!("a={inner}"), format!("a={}", encode("http://h2/?a=1&token=secret"))),
            (&format!("a={twice}"), format!("a={}", encode("http://h1/?u=http%3A%2F%2Fxxxxx%40h2%2Fx"))),
        ] {
            let got = query_values(query, is_secret_name);
            assert_eq!(got, want, "{query}");
            assert_eq!(query_values(&got, is_secret_name), want, "masked again: {query}");
        }
        // Nested deeper than what is looked into.
        let deep = (0..20).fold("http://u:S3CRET@h".to_owned(), |s, _| encode(&s));
        assert_eq!(query_values(&format!("a={deep}"), is_secret_name), "a=xxxxx");
        // In a quoted string of a query.
        let selector = |url: &str| format!("query={}", encode(&format!(r#"up{{a="{url}",b="x@y"}}"#)));
        assert_eq!(query_values(&selector("http://u:S3CRET@h"), is_secret_name), selector("http://xxxxx@h"));
    }

    #[test]
    fn keeps_query_values_without_credentials() {
        for query in [
            "target=http%3a%2f%2fh%3A80%2Fa%3Fb%3Dc+d&x=%zz%",
            "target=http://h/a@b&mail=a%40b.com&image=r:t@sha256:0",
            "target=http://@h/",
            "query=up%7Ba%3D~%22b%3F%22%2Ctoken%3D%22x%22%7D",
            "query=up%7Burl%3D%22http%3A%2F%2Fh%22%2Cmail%3D%22a%40b%22%7D+%2B+1",
            "a=100%25&b=%2525&a",
        ] {
            assert!(matches!(query_values(query, is_secret_name), Cow::Borrowed(q) if q == query), "{query}");
        }
    }

    #[test]
    fn long_queries_need_no_deep_stack() {
        let query = "?".repeat(1 << 20) + "a=b" + &"?http://a:b/".repeat(1 << 16) + &"%25".repeat(1 << 16);
        assert!(query_values(&query, is_secret_name).starts_with("???"));
    }
}
