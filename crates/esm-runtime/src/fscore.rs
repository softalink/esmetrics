//! `lib/fs/fscore`. It lives here because `flagutil` needs it, and `esm_fs` depends on this crate.
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::redact;

/// Fetches an `https://` url, following redirects, and returns the status and the body.
///
/// This crate has no TLS, so the crate which has it registers one with
/// `inventory::submit!`, as esm-http does.
pub struct HttpsFetcher(pub FetchFn);

/// The signature of an [`HttpsFetcher`].
pub type FetchFn = fn(&str) -> Result<(u16, Vec<u8>)>;
inventory::collect!(HttpsFetcher);

fn is_https_url(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
}

/// Reads a password from a file or an http url, without trailing whitespace.
pub fn read_password_from_file_or_http(path: &str) -> Result<String> {
    let data = read_file_or_http(path)?;
    Ok(String::from_utf8_lossy(&data).trim_end().to_owned())
}

/// Reads `path` from the local filesystem, or over http if it is an `http://` url.
pub fn read_file_or_http(path: &str) -> Result<Vec<u8>> {
    if !is_http_url(path) {
        return std::fs::read(path).with_context(|| format!("cannot read {path:?}"));
    }
    let shown = redact::url(path);
    let (status, body) = http_get(path).with_context(|| format!("cannot fetch {shown:?}"))?;
    if status != 200 {
        let len = body.len();
        bail!("unexpected status code when fetching {shown:?}: {status}, expecting 200; response: {len} bytes");
    }
    Ok(body)
}

/// Returns `path` joined to `base_dir`, unless it is absolute or a url.
pub fn get_filepath(base_dir: &str, path: &str) -> String {
    if Path::new(path).is_absolute() || is_http_url(path) {
        return path.to_owned();
    }
    Path::new(base_dir).join(path).to_string_lossy().into_owned()
}

/// Whether `target` is a url with an http or https scheme and a host.
pub fn is_http_url(target: &str) -> bool {
    let Some((scheme, rest)) = target.split_once("://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) && !host.is_empty()
}

/// Like Go's `http.Get`, at most this many requests are made while following redirects.
const MAX_REQUESTS: usize = 10;

/// A minimal HTTP/1.0 GET which follows redirects. From the first `https://` url on, the
/// registered [`HttpsFetcher`] takes over.
fn http_get(url: &str) -> Result<(u16, Vec<u8>)> {
    let mut url = url.to_owned();
    for _ in 0..MAX_REQUESTS {
        if is_https_url(&url) {
            let fetcher = inventory::iter::<HttpsFetcher>.into_iter().next().context("https urls aren't supported")?;
            return (fetcher.0)(&url);
        }
        let response = http_get_once(&url)?;
        match response.location {
            Some(location) if matches!(response.status, 301 | 302 | 303 | 307 | 308) => {
                url = resolve_location(&url, &location);
            }
            _ => return Ok((response.status, response.body)),
        }
    }
    bail!("stopped after {MAX_REQUESTS} redirects")
}

/// The parts of an http url; `target` is the path with the query.
struct Url<'a> {
    scheme: &'a str,
    authority: &'a str,
    target: &'a str,
}

fn split_url(url: &str) -> Result<Url<'_>> {
    let (scheme, rest) = url.split_once("://").context("missing scheme")?;
    let rest = rest.split('#').next().unwrap_or("");
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, target) = rest.split_at(split);
    Ok(Url { scheme, authority, target })
}

/// Resolves the `Location` of a redirect from `base`. A relative one keeps the authority of
/// `base`, including the credentials.
fn resolve_location(base: &str, location: &str) -> String {
    let Ok(Url { scheme, authority, target }) = split_url(base) else { return location.to_owned() };
    let is_absolute = location.split_once("://").is_some_and(|(s, _)| !s.contains(['/', '?', '#']));
    if is_absolute {
        // Like Go, credentials follow an upgrade to https on the same host.
        let upgraded =
            authority.rsplit_once('@').zip(location.split_once("://")).and_then(|((userinfo, host), (to, rest))| {
                let same = scheme.eq_ignore_ascii_case("http") && to.eq_ignore_ascii_case("https");
                let target_host = rest.split(['/', '?', '#']).next().unwrap_or("");
                (same && target_host == host).then(|| format!("{to}://{userinfo}@{rest}"))
            });
        return upgraded.unwrap_or_else(|| location.to_owned());
    }
    if location.starts_with("//") {
        return format!("{scheme}:{location}");
    }
    let base_path = target.split('?').next().unwrap_or("");
    let split = location.find(['?', '#']).unwrap_or(location.len());
    let (path, query) = location.split_at(split);
    let joined = match path {
        "" => base_path.to_owned(),
        _ if path.starts_with('/') => path.to_owned(),
        _ => format!("{}/{path}", base_path.rsplit_once('/').map_or("", |(dir, _)| dir)),
    };
    format!("{scheme}://{authority}{}{query}", remove_dot_segments(&joined))
}

fn remove_dot_segments(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut segments = path.split('/').skip(1).peekable();
    while let Some(segment) = segments.next() {
        match segment {
            "." | ".." => {
                if segment == ".." {
                    out.pop();
                }
                // A trailing dot segment names a directory.
                if segments.peek().is_none() {
                    out.push("");
                }
            }
            _ => out.push(segment),
        }
    }
    format!("/{}", out.join("/"))
}

struct Response {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

fn http_get_once(url: &str) -> Result<Response> {
    let Url { scheme, authority, target } = split_url(url)?;
    if !scheme.eq_ignore_ascii_case("http") {
        bail!("unsupported protocol scheme {scheme:?}");
    }
    let (userinfo, host) = match authority.rsplit_once('@') {
        Some((userinfo, host)) => (Some(userinfo), host),
        None => (None, authority),
    };
    // An IPv6 host is bracketed, so only a colon after the bracket starts a port.
    let has_port = host.rsplit_once(':').is_some_and(|(_, p)| !p.contains(']'));
    let address = if has_port { host.to_owned() } else { format!("{host}:80") };
    let slash = if target.starts_with('/') { "" } else { "/" };
    let authorization = userinfo.map(basic_auth_header).unwrap_or_default();

    let mut conn = connect(&address)?;
    conn.set_read_timeout(Some(Duration::from_secs(30)))?;
    conn.set_write_timeout(Some(Duration::from_secs(30)))?;
    // HTTP/1.0 rules out chunked responses.
    // One write, so that the request goes out in one packet.
    let request = format!("GET {slash}{target} HTTP/1.0\r\nHost: {host}\r\n{authorization}Connection: close\r\n\r\n");
    conn.write_all(request.as_bytes())?;
    let mut response = Vec::new();
    conn.read_to_end(&mut response)?;
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").context("malformed http response")?;
    let head = String::from_utf8_lossy(&response[..end]);
    let status = head.split_ascii_whitespace().nth(1).and_then(|s| s.parse().ok()).context("malformed status line")?;
    let location = head.lines().skip(1).filter_map(|line| line.split_once(':'));
    let location = location.into_iter().find(|(name, _)| name.eq_ignore_ascii_case("location"));
    let location = location.map(|(_, value)| value.trim().to_owned()).filter(|v| !v.is_empty());
    Ok(Response { status, location, body: response.split_off(end + 4) })
}

/// Connects with the dial timeout of Go's default HTTP transport.
fn connect(address: &str) -> Result<TcpStream> {
    let mut last_error = None;
    for address in address.to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, Duration::from_secs(30)) {
            Ok(conn) => return Ok(conn),
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.map_or_else(|| anyhow::anyhow!("no addresses for {address:?}"), Into::into))
}

/// The `Authorization` header for the percent-encoded `user[:password]` of a url.
fn basic_auth_header(userinfo: &str) -> String {
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    let mut credentials = percent_decode(user);
    credentials.push(b':');
    credentials.extend(percent_decode(password));
    format!("Authorization: Basic {}\r\n", base64(&credentials))
}

/// Invalid escapes are left as is.
fn percent_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let digit = |i: usize| tail.get(i).and_then(|&c| char::from(c).to_digit(16));
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                rest = &tail[2..];
            }
            _ => {
                out.push(first);
                rest = tail;
            }
        }
    }
    out
}

/// Standard padded base64.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let mut group = [0; 4];
        group[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(group);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(bits >> (18 - 6 * i)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_over_http() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/secret", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0; 1024];
            let n = conn.read(&mut buf).unwrap();
            conn.write_all(b"HTTP/1.0 200 OK\r\n\r\npass \n").unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        assert_eq!(read_password_from_file_or_http(&url).unwrap(), "pass");
        assert!(server.join().unwrap().starts_with("GET /secret HTTP/1.0\r\n"));
    }

    /// Serves one canned response per connection, and returns the requests.
    fn serve(responses: &[&'static str]) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let responses = responses.to_vec();
        let server = std::thread::spawn(move || {
            let serve_one = |response: &str| {
                let (mut conn, _) = listener.accept().unwrap();
                let mut buf = [0; 1024];
                let n = conn.read(&mut buf).unwrap();
                conn.write_all(response.as_bytes()).unwrap();
                String::from_utf8_lossy(&buf[..n]).into_owned()
            };
            responses.iter().map(|r| serve_one(r)).collect()
        });
        (address, server)
    }

    #[test]
    fn resolves_redirect_locations() {
        for (location, want) in [
            ("https://o/p", "https://o/p"),
            ("https://h/s", "https://u@h/s"),
            ("//o/p", "http://o/p"),
            ("/p?q", "http://u@h/p?q"),
            ("p", "http://u@h/a/b/p"),
            ("./p/..", "http://u@h/a/b/"),
            ("?q=2", "http://u@h/a/b/c?q=2"),
            ("/r?next=http://o/", "http://u@h/r?next=http://o/"),
        ] {
            assert_eq!(resolve_location("http://u@h/a/b/c?q=1", location), want, "{location:?}");
        }
    }

    #[test]
    fn sends_url_credentials_as_basic_auth() {
        for (userinfo, want) in [
            ("user:pass@", Some("dXNlcjpwYXNz")),
            ("user@", Some("dXNlcjo=")),
            ("us%40r:p%3Aa@", Some("dXNAcjpwOmE=")),
            ("", None),
        ] {
            let (address, server) = serve(&["HTTP/1.0 200 OK\r\n\r\nok"]);
            read_file_or_http(&format!("http://{userinfo}{address}/p")).unwrap();
            let request = server.join().unwrap().remove(0);
            match want {
                Some(want) => assert!(request.contains(&format!("\r\nAuthorization: Basic {want}\r\n")), "{request:?}"),
                None => assert!(!request.contains("Authorization"), "{request:?}"),
            }
        }
    }

    #[test]
    fn follows_redirects() {
        for status in [301, 302, 303, 307, 308] {
            let first: &'static str = format!("HTTP/1.0 {status} X\r\nlocation: ../c?d=1\r\n\r\n").leak();
            let (address, server) = serve(&[first, "HTTP/1.0 200 OK\r\n\r\nok"]);
            assert_eq!(read_file_or_http(&format!("http://u:p@{address}/a/b/x")).unwrap(), b"ok");
            let requests = server.join().unwrap();
            assert!(requests[1].starts_with("GET /a/c?d=1 HTTP/1.0\r\n"), "{requests:?}");
            // A relative location keeps the credentials.
            assert!(requests[1].contains("Authorization: Basic dTpw"), "{requests:?}");
        }
        // Another server gets no credentials.
        let (target, target_server) = serve(&["HTTP/1.0 200 OK\r\n\r\nmoved"]);
        let first: &'static str = format!("HTTP/1.0 302 Found\r\nLocation: http://{target}/t\r\n\r\n").leak();
        let (address, server) = serve(&[first]);
        assert_eq!(read_file_or_http(&format!("http://u:p@{address}/")).unwrap(), b"moved");
        server.join().unwrap();
        assert!(!target_server.join().unwrap()[0].contains("Authorization"));
    }

    #[test]
    fn stops_after_10_redirects() {
        let (address, server) = serve(&["HTTP/1.0 302 Found\r\nLocation: /again\r\n\r\n"; 10]);
        let err = read_file_or_http(&format!("http://{address}/")).unwrap_err();
        assert!(format!("{err:#}").contains("stopped after 10 redirects"), "{err:#}");
        assert_eq!(server.join().unwrap().len(), 10);
    }

    #[test]
    fn error_statuses_report_the_length_of_the_body() {
        let (address, server) = serve(&["HTTP/1.0 403 Forbidden\r\n\r\nS3CRET_BODY"]);
        let err = format!("{:#}", read_file_or_http(&format!("http://{address}/")).unwrap_err());
        server.join().unwrap();
        assert!(err.contains("403") && !err.contains("S3CRET_BODY"), "{err}");
        assert!(err.contains("response: 11 bytes"), "{err}");
    }
}
