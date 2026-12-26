//! Removal of credentials from the texts which reach logs, errors and HTTP responses.
use std::borrow::Cow;

const MASK: &str = "xxxxx";

/// Whether a query argument, header or parameter of this name carries a credential.
pub(crate) fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "authkey" | "auth_key" | "password" | "passwd" | "secret" | "token" | "apikey" | "api_key")
        || n.ends_with("_token")
        || n.ends_with("_secret")
        || n.ends_with("_password")
}

/// Masks the userinfo of a URL or of a `user:pass@host` address and the secret query arguments.
pub(crate) fn redact_url(s: &str) -> Cow<'_, str> {
    if !s.contains(['@', '?']) {
        return Cow::Borrowed(s);
    }
    let start = s.find("://").map_or(0, |n| n + 3);
    let authority_end = s[start..].find(['/', '?', '#']).map_or(s.len(), |n| start + n);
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
            Some((k, _)) if is_secret_name(&vm_http::url::query_unescape(k).unwrap_or_else(|_| k.into())) => {
                out.push_str(k);
                out.push('=');
                out.push_str(MASK);
            }
            _ => out.push_str(pair),
        }
    }
    Cow::Owned(out)
}

/// The value of the label `name` as it may be shown.
pub(crate) fn redact_label_value<'a>(name: &str, value: &'a str) -> Cow<'a, str> {
    if name.strip_prefix("__param_").is_some_and(is_secret_name) {
        return Cow::Borrowed(MASK);
    }
    // Elsewhere an `@` is more likely part of an e-mail address or the like.
    if matches!(name, "__address__" | "instance") || value.contains("://") {
        return redact_url(value);
    }
    Cow::Borrowed(value)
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
    vm_http::client::read_file_or_http(path).map_err(|e| {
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
    }
}
