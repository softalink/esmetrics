//! Keeping secrets out of logs, error texts and marshaled configs. Go prints most of these as
//! they are; hiding them is the one deliberate deviation from its texts.
use std::borrow::Cow;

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
/// `is_secret` replaced by `secret`. Everything else is kept byte for byte.
pub fn query_values(query: &str, is_secret: impl Fn(&[u8]) -> bool) -> Cow<'_, str> {
    // `;` isn't a separator for Go, but whatever follows it may still be a secret.
    let is_separator = |c| c == '&' || c == ';';
    if query.split(is_separator).all(|pair| matches!(mask_pair(pair, &is_secret), Cow::Borrowed(_))) {
        return Cow::Borrowed(query);
    }
    let mut out = String::with_capacity(query.len());
    for part in query.split_inclusive(is_separator) {
        let pair = part.strip_suffix(is_separator).unwrap_or(part);
        out.push_str(&mask_pair(pair, &is_secret));
        out.push_str(&part[pair.len()..]);
    }
    Cow::Owned(out)
}

/// A `name=value` pair with a secret value replaced. A value may hold a further URL, as in a
/// comma-separated list of them, so its parameters are looked at too.
fn mask_pair<'a>(pair: &'a str, is_secret: &dyn Fn(&[u8]) -> bool) -> Cow<'a, str> {
    if let Some((name, value)) = pair.split_once('=')
        && !value.is_empty()
        && is_secret(&decode(name))
    {
        return Cow::Owned(format!("{name}=secret"));
    }
    match pair.split_once('?').map(|(head, rest)| (head, mask_pair(rest, is_secret))) {
        Some((head, Cow::Owned(rest))) => Cow::Owned(format!("{head}?{rest}")),
        _ => Cow::Borrowed(pair),
    }
}

/// Whether the value of a query parameter or of a form field with this name is a secret.
pub fn is_secret_name(name: &[u8]) -> bool {
    is_credential_name(&String::from_utf8_lossy(name), &["code"])
}

/// Whether the value of the HTTP header `name` is a secret.
pub fn is_secret_header(name: &str) -> bool {
    is_credential_name(name, &["authorization", "cookie"])
}

/// Whether `name` names a credential. Case and the punctuation between words don't matter.
/// `extra` lists further last words.
fn is_credential_name(name: &str, extra: &[&str]) -> bool {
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
        || matches!(last, "pass" | "pwd" | "auth" | "authentication" | "sig")
        || extra.contains(&last)
        || joined == "key"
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
        ] {
            assert_eq!(url(input), want, "{input}");
        }
    }
}
