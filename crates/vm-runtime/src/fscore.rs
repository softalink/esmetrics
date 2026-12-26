//! `lib/fs/fscore`. It lives here because `flagutil` needs it, and `vm_fs` depends on this crate.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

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
    let (status, mut body) = http_get(path).with_context(|| format!("cannot fetch {path:?}"))?;
    if status != 200 {
        body.truncate(4 * 1024);
        let body = String::from_utf8_lossy(&body);
        bail!("unexpected status code when fetching {path:?}: {status}, expecting 200; response: {body:?}");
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

/// A minimal HTTP/1.0 GET without redirects. TLS isn't supported.
fn http_get(url: &str) -> Result<(u16, Vec<u8>)> {
    let (scheme, rest) = url.split_once("://").context("missing scheme")?;
    if !scheme.eq_ignore_ascii_case("http") {
        bail!("https urls aren't supported");
    }
    let rest = rest.split('#').next().unwrap_or("");
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, target) = rest.split_at(split);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    // An IPv6 host is bracketed, so only a colon after the bracket starts a port.
    let has_port = host.rsplit_once(':').is_some_and(|(_, p)| !p.contains(']'));
    let address = if has_port { host.to_owned() } else { format!("{host}:80") };
    let slash = if target.starts_with('/') { "" } else { "/" };

    let mut conn = TcpStream::connect(address)?;
    conn.set_read_timeout(Some(Duration::from_secs(30)))?;
    conn.set_write_timeout(Some(Duration::from_secs(30)))?;
    // HTTP/1.0 rules out chunked responses.
    // One write, so that the request goes out in one packet.
    let request = format!("GET {slash}{target} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    conn.write_all(request.as_bytes())?;
    let mut response = Vec::new();
    conn.read_to_end(&mut response)?;
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").context("malformed http response")?;
    let head = String::from_utf8_lossy(&response[..end]);
    let status = head.split_ascii_whitespace().nth(1).and_then(|s| s.parse().ok()).context("malformed status line")?;
    Ok((status, response.split_off(end + 4)))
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
}
