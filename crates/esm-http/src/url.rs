//! The parts of Go's `net/url` needed to parse, print and redact URLs and query strings.
use std::borrow::Cow;
use std::fmt::Write;

use anyhow::{Result, bail};
use esm_runtime::redact;

use crate::text::Text;

#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Path,
    PathSegment,
    Host,
    Zone,
    UserPassword,
    QueryComponent,
    Fragment,
}

#[derive(Clone, Default, PartialEq)]
pub struct Userinfo {
    pub username: String,
    pub password: Option<String>,
}

/// Like [`Url::redacted`], a name without a password is taken for a token.
impl std::fmt::Debug for Userinfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let username = if self.password.is_some() { self.username.as_str() } else { "xxxxx" };
        f.debug_struct("Userinfo")
            .field("username", &username)
            .field("password", &self.password.as_ref().map(|_| "xxxxx"))
            .finish()
    }
}

impl std::fmt::Display for Userinfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&escape(&self.username, Encoding::UserPassword))?;
        if let Some(p) = &self.password {
            write!(f, ":{}", escape(p, Encoding::UserPassword))?;
        }
        Ok(())
    }
}

/// Go's `url.URL`. `path` is percent-decoded, `raw_query` isn't.
#[derive(Clone, Default, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub opaque: String,
    pub user: Option<Userinfo>,
    /// `host` or `host:port`; IPv6 addresses are bracketed.
    pub host: String,
    pub path: String,
    pub raw_path: String,
    pub force_query: bool,
    /// Set for URLs with an authority but no path, such as `file:` URLs without a host.
    pub omit_host: bool,
    pub raw_query: String,
    pub fragment: String,
}

impl std::fmt::Debug for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Url")
            .field("scheme", &self.scheme)
            .field("opaque", &redact::url(&self.opaque))
            .field("user", &self.user)
            .field("host", &self.host)
            .field("path", &self.path)
            .field("raw_query", &redact::query_values(&self.raw_query, redact::is_secret_name))
            .finish_non_exhaustive()
    }
}

fn should_escape(c: u8, mode: Encoding) -> bool {
    if c.is_ascii_alphanumeric() {
        return false;
    }
    if matches!(mode, Encoding::Host | Encoding::Zone)
        && matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
    {
        return false;
    }
    match c {
        b'-' | b'_' | b'.' | b'~' => false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => match mode {
            Encoding::Path => c == b'?',
            Encoding::PathSegment => matches!(c, b'/' | b';' | b',' | b'?'),
            Encoding::UserPassword => matches!(c, b'@' | b'/' | b'?' | b':'),
            Encoding::QueryComponent => true,
            Encoding::Fragment => false,
            _ => true,
        },
        b'!' | b'(' | b')' | b'*' if mode == Encoding::Fragment => false,
        _ => true,
    }
}

fn escape(s: &str, mode: Encoding) -> String {
    let mut out = String::with_capacity(s.len());
    escape_into(&mut out, s.as_bytes(), mode);
    out
}

fn escape_into(out: &mut String, s: &[u8], mode: Encoding) {
    for &b in s {
        if b == b' ' && mode == Encoding::QueryComponent {
            out.push('+');
        } else if should_escape(b, mode) {
            let _ = write!(out, "%{b:02X}");
        } else {
            out.push(char::from(b));
        }
    }
}

fn hex_value(c: u8) -> Option<u8> {
    char::from(c).to_digit(16).map(|d| d as u8)
}

fn unescape_bytes(s: &[u8], mode: Encoding) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'%' => {
                let (hi, lo) = (s.get(i + 1).copied().and_then(hex_value), s.get(i + 2).copied().and_then(hex_value));
                let bad = || {
                    let end = (i + 3).min(s.len());
                    anyhow::anyhow!("invalid URL escape {:?}", String::from_utf8_lossy(&s[i..end]))
                };
                let (Some(hi), Some(lo)) = (hi, lo) else { return Err(bad()) };
                let v = hi << 4 | lo;
                if mode == Encoding::Host && hi < 8 && &s[i..i + 3] != b"%25" {
                    return Err(bad());
                }
                if mode == Encoding::Zone && v != b' ' && v != b'%' && should_escape(v, Encoding::Host) {
                    return Err(bad());
                }
                out.push(v);
                i += 3;
            }
            b'+' if mode == Encoding::QueryComponent => {
                out.push(b' ');
                i += 1;
            }
            c => {
                if matches!(mode, Encoding::Host | Encoding::Zone) && c < 0x80 && should_escape(c, mode) {
                    bail!("invalid character {:?} in host name", String::from(char::from(c)));
                }
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// Invalid UTF-8 produced by escapes is replaced, since the crate keeps URL parts as strings.
fn unescape(s: &str, mode: Encoding) -> Result<String> {
    let b = unescape_bytes(s.as_bytes(), mode)?;
    Ok(String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Go's `url.QueryEscape`.
pub fn query_escape(s: &str) -> String {
    escape(s, Encoding::QueryComponent)
}

/// [`query_escape`] for bytes which needn't be UTF-8.
pub fn query_escape_bytes(s: &[u8]) -> String {
    let mut out = String::with_capacity(s.len());
    escape_into(&mut out, s, Encoding::QueryComponent);
    out
}

/// Go's `url.PathEscape`.
pub fn path_escape(s: &str) -> String {
    escape(s, Encoding::PathSegment)
}

/// Go's `url.QueryUnescape`.
pub fn query_unescape(s: &str) -> Result<String> {
    unescape(s, Encoding::QueryComponent)
}

/// Go's `url.PathUnescape`.
pub fn path_unescape(s: &str) -> Result<String> {
    unescape(s, Encoding::PathSegment)
}

/// Whether `s` may be sent as a path without escaping it again.
fn valid_encoded_path(s: &str) -> bool {
    s.bytes().all(|b| b"!$&'()*+,;=:@[]%".contains(&b) || !should_escape(b, Encoding::Path))
}

fn split_scheme(raw: &str) -> Result<(&str, &str)> {
    for (i, c) in raw.bytes().enumerate() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' if i > 0 => {}
            b':' if i == 0 => bail!("missing protocol scheme"),
            b':' => return Ok((&raw[..i], &raw[i + 1..])),
            _ => break,
        }
    }
    Ok(("", raw))
}

fn valid_optional_port(port: &str) -> bool {
    port.is_empty() || port.strip_prefix(':').is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_host(host: &str) -> Result<String> {
    match host.rfind('[') {
        Some(0) => {
            let Some(close) = host.rfind(']') else { bail!("missing ']' in host") };
            let colon_port = &host[close + 1..];
            if !valid_optional_port(colon_port) {
                bail!("invalid port {colon_port:?} after host");
            }
            let name = &host[1..close];
            let name = match name.find("%25") {
                Some(z) => unescape(&name[..z], Encoding::Host)? + &unescape(&name[z..], Encoding::Zone)?,
                None => unescape(name, Encoding::Host)?,
            };
            if name.split('%').next().unwrap_or("").parse::<std::net::Ipv6Addr>().is_err() {
                bail!("invalid host: not an IPv6 address");
            }
            Ok(format!("[{name}]{colon_port}"))
        }
        Some(_) => bail!("invalid IP-literal"),
        None => {
            if let Some(i) = host.rfind(':') {
                let colon_port = &host[i..];
                if !valid_optional_port(colon_port) {
                    bail!("invalid port {colon_port:?} after host");
                }
                // Go rejects several colons outside brackets.
                if host.find(':') != Some(i) {
                    bail!("invalid port {:?} after host", &host[host.find(':').unwrap_or(0)..]);
                }
            }
            unescape(host, Encoding::Host)
        }
    }
}

fn parse_authority(authority: &str) -> Result<(Option<Userinfo>, String)> {
    let at = authority.rfind('@');
    let host = parse_host(&authority[at.map_or(0, |i| i + 1)..])?;
    let Some(at) = at else { return Ok((None, host)) };
    let userinfo = &authority[..at];
    if !userinfo.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:~!$&'()*+,;=%@".contains(&b)) {
        bail!("net/url: invalid userinfo");
    }
    let user = match userinfo.split_once(':') {
        None => Userinfo { username: unescape(userinfo, Encoding::UserPassword)?, password: None },
        Some((u, p)) => Userinfo {
            username: unescape(u, Encoding::UserPassword)?,
            password: Some(unescape(p, Encoding::UserPassword)?),
        },
    };
    Ok((Some(user), host))
}

impl Url {
    /// Go's `url.Parse`: absolute or relative URL.
    pub fn parse(raw: &str) -> Result<Url> {
        let (u, frag) = raw.split_once('#').unwrap_or((raw, ""));
        // The whole of `raw` is checked, as a password holding `#` would be cut off with it.
        let mut url = Self::parse_inner(u, false).map_err(|e| parse_error(raw, u, e))?;
        if !frag.is_empty() {
            url.fragment = unescape(frag, Encoding::Fragment).map_err(|e| parse_error(raw, raw, e))?;
        }
        Ok(url)
    }

    /// Go's `url.ParseRequestURI`: an absolute URI or an absolute path.
    pub fn parse_request_uri(raw: &str) -> Result<Url> {
        Self::parse_inner(raw, true).map_err(|e| parse_error(raw, raw, e))
    }

    fn parse_inner(raw: &str, via_request: bool) -> Result<Url> {
        if raw.bytes().any(|b| b < b' ' || b == 0x7f) {
            bail!("net/url: invalid control character in URL");
        }
        if raw.is_empty() && via_request {
            bail!("empty url");
        }
        let mut url = Url::default();
        if raw == "*" {
            url.path = "*".to_owned();
            return Ok(url);
        }
        let (scheme, mut rest) = split_scheme(raw)?;
        url.scheme = scheme.to_ascii_lowercase();
        if rest.ends_with('?') && rest.matches('?').count() == 1 {
            url.force_query = true;
            rest = &rest[..rest.len() - 1];
        } else if let Some((r, q)) = rest.split_once('?') {
            rest = r;
            url.raw_query = q.to_owned();
        }
        if !rest.starts_with('/') {
            if !url.scheme.is_empty() {
                url.opaque = rest.to_owned();
                return Ok(url);
            }
            if via_request {
                bail!("invalid URI for request");
            }
            if rest.split('/').next().is_some_and(|s| s.contains(':')) {
                bail!("first path segment in URL cannot contain colon");
            }
        }
        if (!url.scheme.is_empty() || !via_request && !rest.starts_with("///")) && rest.starts_with("//") {
            let authority = &rest[2..];
            let (authority, path) = authority.split_at(authority.find('/').unwrap_or(authority.len()));
            let (user, host) = parse_authority(authority)?;
            url.user = user;
            url.host = host;
            rest = path;
        } else if !url.scheme.is_empty() && rest.starts_with('/') {
            url.omit_host = true;
        }
        url.set_path(rest)?;
        Ok(url)
    }

    /// Sets `path` from its escaped form.
    pub fn set_path(&mut self, escaped: &str) -> Result<()> {
        self.path = unescape(escaped, Encoding::Path)?;
        self.raw_path = if escape(&self.path, Encoding::Path) == escaped { String::new() } else { escaped.to_owned() };
        Ok(())
    }

    /// The path as sent on the wire.
    pub fn escaped_path(&self) -> String {
        if !self.raw_path.is_empty()
            && valid_encoded_path(&self.raw_path)
            && unescape(&self.raw_path, Encoding::Path).is_ok_and(|p| p == self.path)
        {
            return self.raw_path.clone();
        }
        if self.path == "*" {
            return "*".to_owned();
        }
        escape(&self.path, Encoding::Path)
    }

    /// The percent-decoded path with the bytes which `path` can't hold if they aren't UTF-8.
    pub fn path_bytes(&self) -> Cow<'_, [u8]> {
        match unescape_bytes(self.raw_path.as_bytes(), Encoding::Path) {
            Ok(b) if !b.is_empty() && String::from_utf8_lossy(&b) == self.path => b.into(),
            _ => self.path.as_bytes().into(),
        }
    }

    /// `host` without the port and IPv6 brackets.
    pub fn hostname(&self) -> &str {
        split_host_port_lax(&self.host).0
    }

    /// The port of `host`, or `""`.
    pub fn port(&self) -> &str {
        split_host_port_lax(&self.host).1
    }

    /// Go's `URL.RequestURI`: the path and query of a request line.
    pub fn request_uri(&self) -> String {
        let mut result = self.opaque.clone();
        if result.is_empty() {
            result = self.escaped_path();
            if result.is_empty() {
                result.push('/');
            }
        } else if result.starts_with("//") {
            result = format!("{}:{result}", self.scheme);
        }
        if self.force_query || !self.raw_query.is_empty() {
            result.push('?');
            result.push_str(&self.raw_query);
        }
        result
    }

    /// The query parameters; malformed pairs are skipped.
    pub fn query(&self) -> Values {
        Values::parse(&self.raw_query)
    }

    /// Go's `URL.Redacted`: `String()` with the password replaced by `xxxxx`. Unlike Go, a
    /// username without a password, which is usually a token, and the values of secret query
    /// parameters are hidden too.
    pub fn redacted(&self) -> String {
        let mut u = self.clone();
        if let Some(user) = &mut u.user {
            match &mut user.password {
                Some(password) => "xxxxx".clone_into(password),
                None => "xxxxx".clone_into(&mut user.username),
            }
        }
        // In `user:password@host`, a URL without a scheme, the user is taken for the scheme.
        if let Some((_, host)) = u.opaque.rsplit_once('@') {
            u.opaque = format!("xxxxx@{host}");
        }
        if let Cow::Owned(query) = redact::query_values(&u.raw_query, redact::is_secret_name) {
            u.raw_query = query;
        }
        u.to_string()
    }
}

/// The error for `shown`, a part of `raw`. With credentials around, the cause is left out, as it
/// may quote a piece of the password.
fn parse_error(raw: &str, shown: &str, cause: anyhow::Error) -> anyhow::Error {
    if raw.contains('@') {
        return anyhow::anyhow!("parse {:?}: invalid URL", redact::url(raw));
    }
    anyhow::anyhow!("parse {:?}: {cause}", redact::url(shown))
}

/// Go's `splitHostPort` of `net/url`, which never fails.
fn split_host_port_lax(hostport: &str) -> (&str, &str) {
    let (mut host, mut port) = (hostport, "");
    if let Some(colon) = host.rfind(':')
        && valid_optional_port(&host[colon..])
    {
        port = &host[colon + 1..];
        host = &host[..colon];
    }
    (host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host), port)
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::new();
        if !self.scheme.is_empty() {
            out.push_str(&self.scheme);
            out.push(':');
        }
        if !self.opaque.is_empty() {
            out.push_str(&self.opaque);
        } else {
            let has_authority = !self.scheme.is_empty() || !self.host.is_empty() || self.user.is_some();
            if has_authority && !(self.omit_host && self.host.is_empty() && self.user.is_none()) {
                if !self.host.is_empty() || !self.path.is_empty() || self.user.is_some() {
                    out.push_str("//");
                }
                if let Some(user) = &self.user {
                    let _ = write!(out, "{user}@");
                }
                out.push_str(&escape(&self.host, Encoding::Host));
            }
            let path = self.escaped_path();
            if !path.is_empty() && !path.starts_with('/') && !self.host.is_empty() {
                out.push('/');
            }
            if out.is_empty() && path.split('/').next().is_some_and(|s| s.contains(':')) {
                out.push_str("./");
            }
            out.push_str(&path);
        }
        if self.force_query || !self.raw_query.is_empty() {
            out.push('?');
            out.push_str(&self.raw_query);
        }
        if !self.fragment.is_empty() {
            out.push('#');
            out.push_str(&escape(&self.fragment, Encoding::Fragment));
        }
        f.write_str(&out)
    }
}

/// Go's `url.Values`, keeping the order in which the pairs were added.
///
/// Keys and values are bytes, as in Go. The `&str` methods show invalid UTF-8 as U+FFFD;
/// lookups compare the bytes, so such keys don't match.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values(Vec<(Text, Text)>);

impl Values {
    /// Parses a query string, skipping malformed pairs.
    pub fn parse(query: &str) -> Values {
        let mut v = Values::default();
        let _ = v.parse_into(query);
        v
    }

    /// Appends the pairs of `query`; returns the first error after processing all of them.
    pub fn parse_into(&mut self, query: &str) -> Result<()> {
        self.parse_bytes_into(query.as_bytes())
    }

    /// [`parse_into`](Self::parse_into) for a body which needn't be UTF-8.
    pub fn parse_bytes_into(&mut self, query: &[u8]) -> Result<()> {
        let mut first_err = None;
        for pair in query.split(|&b| b == b'&').filter(|p| !p.is_empty()) {
            if pair.contains(&b';') {
                first_err.get_or_insert_with(|| anyhow::anyhow!("invalid semicolon separator in query"));
                continue;
            }
            let eq = pair.iter().position(|&b| b == b'=');
            let (k, v) = eq.map_or((pair, &b""[..]), |i| (&pair[..i], &pair[i + 1..]));
            let unescape = |s| unescape_bytes(s, Encoding::QueryComponent);
            match (unescape(k), unescape(v)) {
                (Ok(k), Ok(v)) => self.add_bytes(k, v),
                (Err(e), _) | (_, Err(e)) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    fn find<'a>(&'a self, key: &'a [u8]) -> impl Iterator<Item = &'a Text> + 'a {
        self.0.iter().filter(move |(k, _)| k.as_bytes() == key).map(|(_, v)| v)
    }

    fn first(&self, key: &str) -> Option<&Text> {
        self.0.iter().find(|(k, _)| k.as_bytes() == key.as_bytes()).map(|(_, v)| v)
    }

    /// The first value of `key`, or `""`.
    pub fn get(&self, key: &str) -> &str {
        self.first(key).map_or("", Text::as_str)
    }

    /// The bytes of the first value of `key`, or `b""`.
    pub fn get_bytes(&self, key: &str) -> &[u8] {
        self.first(key).map_or(b"", Text::as_bytes)
    }

    pub fn get_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.find(key.as_bytes()).map(Text::as_str)
    }

    pub fn get_all_bytes<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a {
        self.find(key.as_bytes()).map(Text::as_bytes)
    }

    /// The pairs in the order they were added.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn iter_bytes(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.0.iter().map(|(k, v)| (k.as_bytes(), v.as_bytes()))
    }

    pub fn has(&self, key: &str) -> bool {
        self.first(key).is_some()
    }

    pub fn add(&mut self, key: &str, value: &str) {
        self.0.push((Text::Utf8(key.to_owned()), Text::Utf8(value.to_owned())));
    }

    pub fn add_bytes(&mut self, key: Vec<u8>, value: Vec<u8>) {
        self.0.push((Text::from_bytes(key), Text::from_bytes(value)));
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.del(key);
        self.add(key, value);
    }

    pub fn del(&mut self, key: &str) {
        self.0.retain(|(k, _)| k.as_bytes() != key.as_bytes());
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Go's `Values.Encode`: sorted by key.
    pub fn encode(&self) -> String {
        let mut sorted: Vec<&(Text, Text)> = self.0.iter().collect();
        sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        let mut out = String::new();
        for (k, v) in sorted {
            if !out.is_empty() {
                out.push('&');
            }
            escape_into(&mut out, k.as_bytes(), Encoding::QueryComponent);
            out.push('=');
            escape_into(&mut out, v.as_bytes(), Encoding::QueryComponent);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints_like_go() {
        for s in [
            "http://user:p%40ss@[::1]:8429/a%2Fb/c?x=1&y=%20#frag",
            "//host/path",
            "/relative?q",
            "mailto:a@b",
            "http://some-url/path",
            "tls+socks5://some-sock-path",
            "file:///tmp/x",
        ] {
            assert_eq!(Url::parse(s).unwrap().to_string(), s);
        }
        let u = Url::parse("HTTP://u:secret@h:1/x y?a=b").unwrap();
        assert_eq!((u.scheme.as_str(), u.hostname(), u.port()), ("http", "h", "1"));
        assert_eq!(u.redacted(), "http://u:xxxxx@h:1/x%20y?a=b");

        // Without a scheme, the user is taken for one.
        assert_eq!(Url::parse("u:p@ss@h:1/x?a=b").unwrap().redacted(), "u:xxxxx@h:1/x?a=b");
        assert_eq!(Url::parse("mailto:x").unwrap().redacted(), "mailto:x");
        for bad in [":invalid-proxy-url", "http://some-url:bad-port", "127.0.0.1:8880", "http://a b/", "%zz"] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Url::parse("invalid-proxy-url").unwrap().path, "invalid-proxy-url");
    }

    /// Go keeps the decoded bytes even if they aren't UTF-8.
    #[test]
    fn keeps_bytes_which_are_not_utf8() {
        let v = Values::parse("a=%ff&a=%fe&%80=x");
        assert_eq!(v.encode(), "a=%FF&a=%FE&%80=x");
    }

    #[test]
    fn path_bytes_keeps_bytes_which_are_not_utf8() {
        let u = Url::parse_request_uri("/a%ff/b").unwrap();
        assert_eq!(&*u.path_bytes(), b"/a\xff/b");
        assert_eq!(u.path, "/a\u{fffd}/b");
        assert_eq!(u.to_string(), "/a%ff/b");
    }

    #[test]
    fn query_values() {
        let v = Values::parse("b=2&a=x+y&a=%26&bad=%zz&s;=1");
        assert_eq!(v.get_all("a").collect::<Vec<_>>(), ["x y", "&"]);
        assert_eq!(v.encode(), "a=x+y&a=%26&b=2");
    }

    #[test]
    fn debug_output_hides_secrets() {
        for raw in ["http://user:S3CRET1@h/p?token=S3CRET2&a=b", "http://S3CRET3@h/p?authKey=S3CRET4"] {
            let url = Url::parse(raw).unwrap();
            let out = format!("{url:?} {:?}", url.user);
            assert!(!out.contains("S3CRET") && out.contains("host: \"h\""), "{out}");
        }
    }
}
