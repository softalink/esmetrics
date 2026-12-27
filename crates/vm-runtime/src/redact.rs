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
    let urls = Urls { is_secret: &is_secret_name, hidden: "secret" };
    urls.query(query, &is_secret, &|value| match urls.value(value, 0) {
        Cow::Owned(masked) => Some(masked),
        Cow::Borrowed(_) => None,
    })
}

/// `value`, a query value, with the userinfo and the parameters passing `is_secret` hidden in the
/// URLs it consists of or holds, also if it is percent-encoded or if they are nested. `hidden`
/// replaces the parameters. A value without credentials is borrowed.
pub fn query_value<'a>(value: &'a str, is_secret: &dyn Fn(&[u8]) -> bool, hidden: &str) -> Cow<'a, str> {
    Urls { is_secret, hidden }.value(value, 0)
}

/// How many levels of percent-encoding are looked into. This bounds the time, which may double with
/// every level.
const MAX_ENCODINGS: usize = 6;

/// Masks URLs inside of query values.
struct Urls<'f> {
    is_secret: &'f dyn Fn(&[u8]) -> bool,
    hidden: &'f str,
}

impl Urls<'_> {
    /// Masks the values whose name passes `is_secret`, and the others with `mask_value`.
    fn query<'a>(
        &self,
        query: &'a str,
        is_secret: &dyn Fn(&[u8]) -> bool,
        mask_value: &dyn Fn(&str) -> Option<String>,
    ) -> Cow<'a, str> {
        // `;` isn't a separator for Go, but whatever follows it may still be a secret.
        let is_separator = |c| c == '&' || c == ';';
        let mut out = String::with_capacity(query.len());
        for part in query.split_inclusive(is_separator) {
            let pair = part.strip_suffix(is_separator).unwrap_or(part);
            let named = mask_named(pair, is_secret, self.hidden);
            let name = named.split_once('=').map(|(name, _)| name).filter(|name| !name.contains("://"));
            let value_start = name.map_or(0, |name| name.len() + 1);
            out.push_str(&named[..value_start]);
            let value = &named[value_start..];
            out.push_str(mask_value(value).as_deref().unwrap_or(value));
            out.push_str(&part[pair.len()..]);
        }
        borrow_if_same(query, out)
    }

    /// `depth` is the number of encodings already removed.
    fn value<'a>(&self, value: &'a str, depth: usize) -> Cow<'a, str> {
        let shown = self.urls(value, depth);
        match self.encoded(&shown, depth) {
            Some(masked) => Cow::Owned(masked),
            None => shown,
        }
    }

    /// Masks what is visible in `value` only after decoding it; `None` if there is nothing to mask.
    fn encoded(&self, value: &str, depth: usize) -> Option<String> {
        if !has_escape(value) {
            return None;
        }
        if depth >= MAX_ENCODINGS {
            return Some(MASK.to_owned());
        }
        let decoded = String::from_utf8_lossy(&decode(value)).into_owned();
        match self.value(&decoded, depth + 1) {
            Cow::Owned(masked) => Some(escape(&masked)),
            Cow::Borrowed(_) => None,
        }
    }

    /// Masks the URLs of a text which isn't percent-encoded as a whole.
    fn urls<'a>(&self, text: &'a str, depth: usize) -> Cow<'a, str> {
        // A URL without a scheme has no spaces, quotes and the like before its parameters.
        let is_url_char = |c: char| c.is_alphanumeric() || "-._~:/%@+[]".contains(c);
        if text.starts_with('/') || text.split_once('?').is_some_and(|(head, _)| head.chars().all(is_url_char)) {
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
        // The userinfo and the names in URLs nested without encoding are masked by now or by `query`.
        // A nested URL which wasn't encoded again may still hold spaces and quotes.
        let mask_value = |value: &str| {
            let quote_len = usize::from(value.starts_with(['"', '\'']));
            match mask_userinfo(&value[quote_len..]) {
                Cow::Owned(masked) => {
                    let masked = format!("{}{masked}", &value[..quote_len]);
                    Some(self.encoded(&masked, depth).unwrap_or(masked))
                }
                Cow::Borrowed(_) => self.encoded(value, depth),
            }
        };
        let query = |part| self.query(part, self.is_secret, &mask_value);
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

/// Hides the userinfo after every `://`. A password may hold `&`, so an `@` in the parameter after a
/// nested URL without a path hides what is between them, too.
fn mask_userinfo(s: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let (mut done, mut from, mut is_first) = (0, 0, true);
    // The end of the current word and its last `@`, found once per word.
    let (mut word_end, mut word_at) = (0, None);
    while let Some(n) = s[from..].find("://") {
        let start = from + n + 3;
        let is_whole = std::mem::take(&mut is_first) && s[..start - 3].chars().all(is_scheme_char);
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
    fn looks_into_six_encodings() {
        let nest = |s: &str, n: usize| (0..n).fold(s.to_owned(), |s, _| escape(&s));
        for n in 0..=6 {
            for secret in ["http://h/?a=1&token=S3CRET", "http://h/?a=1&b=http://u:S3CRET@h", "h/x?token=S3CRET"] {
                // Unencoded, the `&` ends the value.
                let got = query_values(&format!("a={}", nest(secret, n)), is_secret_name).into_owned();
                assert!(!got.contains("S3CRET") && got != "a=xxxxx", "{n} {secret}: {got}");
            }
            let kept = format!("a={}", nest("http://h/?a=1&b=2", n));
            assert_eq!(query_values(&kept, is_secret_name), kept);
        }
        // Every URL is encoded once more than the one which holds it.
        let urls = (0..5).fold("http://h/".to_owned(), |s, _| format!("http://h/?u={}", escape(&s)));
        assert_eq!(query_value(&urls, &is_secret_name, "secret"), urls);
    }

    #[test]
    fn hides_malformed_passwords_of_nested_urls() {
        for url in
            ["http://h/?u=http://u:pa S3CRET@h", r#"x?q="http://u:pa S3CRET@h""#, "http://h/?u=http://u:p\"S3CRET@h"]
        {
            let got = query_values(&format!("a={}", escape(url)), is_secret_name).into_owned();
            assert!(!got.contains("S3CRET"), "{got}");
        }
    }

    #[test]
    fn long_values_take_linear_time() {
        let start = std::time::Instant::now();
        let long = "a".repeat(1 << 19) + &"://".repeat(1 << 17) + "@%25252541";
        query_values(&format!("a={long}"), is_secret_name);
        // Every level is looked at twice.
        let branching = "?x=".repeat(6) + &"a".repeat(1 << 20) + "%25252525252541";
        query_values(&format!("a=/{branching}"), is_secret_name);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn long_queries_need_no_deep_stack() {
        let query = "?".repeat(1 << 20) + "a=b" + &"?http://a:b/".repeat(1 << 16) + &"%25".repeat(1 << 16);
        assert!(query_values(&query, is_secret_name).starts_with("???"));
    }
}
