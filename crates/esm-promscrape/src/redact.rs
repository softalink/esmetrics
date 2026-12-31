//! Removal of credentials from the texts which reach logs, errors and HTTP responses.
use std::borrow::Cow;

const MASK: &str = "xxxxx";

/// Whether a query argument, header or parameter of this name carries a credential.
pub(crate) fn is_secret_name(name: &str) -> bool {
    const NAMES: [&str; 19] = [
        "apikey",
        "api_key",
        "assertion",
        "auth",
        "authkey",
        "auth_key",
        "client_assertion",
        "credential",
        "credentials",
        "key",
        "pass",
        "passwd",
        "password",
        "pwd",
        "secret",
        "sig",
        "signature",
        "token",
        "access_key",
    ];
    const SUFFIXES: [&str; 11] = [
        "_access_key",
        "_apikey",
        "_api_key",
        "_assertion",
        "_auth_key",
        "_credential",
        "_password",
        "_secret",
        "_secret_key",
        "_signature",
        "_token",
    ];
    let n = name.to_ascii_lowercase().replace('-', "_");
    // The matcher of the whole program knows compound names such as `accessToken`.
    NAMES.contains(&n.as_str())
        || SUFFIXES.iter().any(|s| n.ends_with(s))
        || esm_runtime::redact::is_secret_name(name.as_bytes())
}

/// Masks the userinfo of a URL or of a `user:pass@host` address and the secret query arguments.
pub(crate) fn redact_url(s: &str) -> Cow<'_, str> {
    // Any part of it may be percent-encoded.
    redact_nested(redact_outer_url(s))
}

fn redact_outer_url(s: &str) -> Cow<'_, str> {
    if !s.contains(['@', '?']) {
        return Cow::Borrowed(s);
    }
    // After a `?` it belongs to a URL in a query value.
    let start = s.find("://").filter(|&n| !s[..n].contains('?')).map_or(0, |n| n + 3);
    let mut authority_end = authority_end(s, start);
    let authority = &s[start..authority_end];
    // A password with `/`, `?` or `#` cuts the authority short, which leaves a port which
    // isn't a number.
    let bad_port = |port: &str| !port.ends_with(']') && !port.bytes().all(|b| b.is_ascii_digit());
    if !authority.contains('@')
        && authority.rsplit_once(':').is_some_and(|(_, port)| bad_port(port))
        && let Some(at) = s.rfind('@').filter(|&at| at >= authority_end)
    {
        authority_end = self::authority_end(s, at + 1);
    }
    let mut out = s[..start].to_owned();
    match s[start..authority_end].rfind('@') {
        Some(at) => {
            out.push_str(MASK);
            out.push_str(&s[start + at..authority_end]);
        }
        None => out.push_str(&s[start..authority_end]),
    }
    let rest = &s[authority_end..];
    let Some((path, query)) = rest.split_once('?') else {
        out.push_str(rest);
        return Cow::Owned(out);
    };
    out.push_str(path);
    out.push('?');
    for (i, pair) in query.split('&').enumerate() {
        if i > 0 {
            out.push('&');
        }
        match pair.split_once('=') {
            // Percent-encoded spellings of the key count too.
            Some((k, _)) if is_secret_name(&esm_http::url::query_unescape(k).unwrap_or_else(|_| k.into())) => {
                out.push_str(k);
                out.push('=');
                out.push_str(MASK);
            }
            Some((k, v)) if !k.contains("://") => {
                out.push_str(k);
                out.push('=');
                out.push_str(&redact_urls(v));
            }
            _ => out.push_str(&redact_urls(pair)),
        }
    }
    Cow::Owned(out)
}

/// Masks the URLs which a query value consists of or holds, percent-encoded or not.
fn redact_urls(value: &str) -> Cow<'_, str> {
    esm_runtime::redact::query_value(value, &|name| is_secret_name(&String::from_utf8_lossy(name)), MASK)
}

/// The value of a query parameter, not encoded for the query yet, as it may be shown.
pub(crate) fn redact_param_value(value: &str) -> Cow<'_, str> {
    let is_url = value.split_once("://").is_some_and(|(scheme, _)| scheme.bytes().all(|b| b.is_ascii_alphanumeric()));
    // This keeps the encoding of the URL as it is.
    if is_url { redact_url(value) } else { redact_urls(value) }
}

fn redact_nested(shown: Cow<'_, str>) -> Cow<'_, str> {
    match redact_urls(&shown) {
        Cow::Owned(masked) => Cow::Owned(masked),
        Cow::Borrowed(_) => shown,
    }
}

fn authority_end(s: &str, start: usize) -> usize {
    s[start..].find(['/', '?', '#']).map_or(s.len(), |n| start + n)
}

/// Redacts every URL in a text which comes from code that echoes its input, such as the
/// errors of OAuth2 token requests.
pub(crate) fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (separator, _) in text.match_indices("://") {
        if separator < done {
            continue;
        }
        let scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
        let start = done + text[done..separator].trim_end_matches(scheme).len();
        // A quoted URL ends at its quote, so that it may hold spaces.
        let quote = text[..start].chars().next_back().filter(|c| matches!(c, '"' | '\''));
        let rest = &text[separator..];
        let len = match quote {
            Some(q) => rest.find(q),
            None => rest.find(|c: char| c.is_whitespace() || c == '"'),
        };
        let end = len.map_or(text.len(), |n| separator + n);
        out.push_str(&text[done..start]);
        out.push_str(&redact_url(&text[start..end]));
        done = end;
    }
    out.push_str(&text[done..]);
    out
}

/// The value of the label `name` as it may be shown.
pub(crate) fn redact_label_value<'a>(name: &str, value: &'a str) -> Cow<'a, str> {
    if name.strip_prefix("__param_").is_some_and(is_secret_name) {
        return Cow::Borrowed(MASK);
    }
    // Elsewhere an `@` is more likely part of an e-mail address or the like.
    if matches!(name, "__address__" | "__metrics_path__" | "instance") || value.contains("://") {
        return redact_url(value);
    }
    redact_urls(value)
}

/// An address without its userinfo, for the `instance` label, which gets stored.
pub(crate) fn strip_userinfo(address: &str) -> &str {
    address.rsplit_once('@').map_or(address, |(_, host)| host)
}

/// The text of `e` with `secret` replaced, for errors of code which echoes its input.
pub(crate) fn hide(e: &anyhow::Error, secrets: &[&str]) -> anyhow::Error {
    let mut text = format!("{e:#}");
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        text = text.replace(s, MASK);
    }
    anyhow::anyhow!(text)
}

/// `fscore.ReadFileOrHTTP`, whose errors don't show the credentials of a URL.
pub(crate) fn read_file_or_http(path: &str) -> anyhow::Result<Vec<u8>> {
    esm_http::client::read_file_or_http(path).map_err(|e| {
        let shown = redact_url(path);
        if shown == path {
            return e;
        }
        anyhow::anyhow!("{}", format!("{e:#}").replace(path, &shown))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_userinfo_and_secret_query_args() {
        assert_eq!(redact_url("http://u:p@h:1/x?a=b&authKey=s"), "http://xxxxx@h:1/x?a=b&authKey=xxxxx");
        assert_eq!(redact_url("u:p@h:1"), "xxxxx@h:1");
        assert_eq!(redact_url("http://h/a@b?auth%4bey=s"), "http://h/a@b?auth%4bey=xxxxx");
        assert_eq!(redact_url("h:9100"), "h:9100");
        assert_eq!(redact_label_value("__param_token", "abc"), "xxxxx");
        assert_eq!(redact_label_value("owner", "a@example.com"), "a@example.com");
        assert_eq!(strip_userinfo("u:p@h:1"), "h:1");
        assert_eq!(redact_url("http://u:p/x@h/m"), "http://xxxxx@h/m");
        assert_eq!(redact_url("http://[::1]/a@b"), "http://[::1]/a@b");
        assert_eq!(redact_text(r#"parse "http://u:p@ bad host": x"#), r#"parse "http://xxxxx@ bad host": x"#);
    }
}
