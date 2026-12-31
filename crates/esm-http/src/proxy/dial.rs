//! The HTTP `CONNECT` and SOCKS5 handshakes, and the proxy environment variables.
use esm_runtime::redact;
use std::io::{Read, Write};
use std::net::IpAddr;

use anyhow::{Context, Result, anyhow, bail};

use crate::headers::Headers;
use crate::netutil::split_host_port;
use crate::url::{Url, Userinfo};

const MAX_CONNECT_RESPONSE: usize = 16 << 10;

/// Establishes a tunnel to `dst_addr` through the HTTP proxy at the other end of `conn`.
pub(crate) fn http_connect(conn: &mut (impl Read + Write), dst_addr: &str, headers: &Headers) -> Result<()> {
    let mut request = format!("CONNECT {dst_addr} HTTP/1.1\r\nHost: {dst_addr}\r\n");
    for (name, value) in headers.iter().filter(|(name, _)| !name.eq_ignore_ascii_case("Host")) {
        request.push_str(&format!("{name}: {}\r\n", value.replace(['\r', '\n'], " ")));
    }
    request.push_str("\r\n");
    conn.write_all(request.as_bytes())
        .and_then(|()| conn.flush())
        .with_context(|| format!("cannot send CONNECT request for dstAddr={dst_addr:?}"))?;
    // Read byte by byte: whatever follows the response belongs to the tunnel.
    let mut response = Vec::new();
    let mut byte = [0];
    while !response.ends_with(b"\r\n\r\n") {
        conn.read_exact(&mut byte).with_context(|| format!("cannot read CONNECT response for dstAddr={dst_addr:?}"))?;
        response.push(byte[0]);
        if response.len() > MAX_CONNECT_RESPONSE {
            bail!("cannot read CONNECT response for dstAddr={dst_addr:?}: too long");
        }
    }
    let head = String::from_utf8_lossy(&response);
    let status_line = head.lines().next().unwrap_or("");
    let status = status_line.split_once(' ').map_or("", |(_, s)| s.trim());
    if !status.starts_with("200") {
        let code = status.split(' ').next().unwrap_or("");
        bail!("unexpected status code received: {code}; want: 200; response body: {status:?}");
    }
    Ok(())
}

fn socks_reply_text(code: u8) -> &'static str {
    match code {
        1 => "general SOCKS server failure",
        2 => "connection not allowed by ruleset",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "TTL expired",
        7 => "command not supported",
        8 => "address type not supported",
        _ => "unknown error",
    }
}

/// Establishes a tunnel to `dst_addr` through the SOCKS5 proxy at the other end of `conn`.
pub(crate) fn socks5_handshake(conn: &mut (impl Read + Write), auth: Option<&Userinfo>, dst_addr: &str) -> Result<()> {
    let greeting: &[u8] = if auth.is_some() { &[5, 2, 0, 2] } else { &[5, 1, 0] };
    conn.write_all(greeting)?;
    conn.flush()?;
    let mut reply = [0; 2];
    conn.read_exact(&mut reply)?;
    if reply[0] != 5 {
        bail!("unexpected protocol version {}", reply[0]);
    }
    match (reply[1], auth) {
        (0, _) => {}
        // Username and password authentication, RFC 1929.
        (2, Some(user)) => {
            let password = user.password.as_deref().unwrap_or("");
            if user.username.is_empty() || user.username.len() > 255 || password.len() > 255 {
                bail!("invalid username/password");
            }
            let mut m = vec![1, user.username.len() as u8];
            m.extend(user.username.as_bytes());
            m.push(password.len() as u8);
            m.extend(password.as_bytes());
            conn.write_all(&m)?;
            conn.flush()?;
            conn.read_exact(&mut reply)?;
            if reply[1] != 0 {
                bail!("username/password authentication failed");
            }
        }
        _ => bail!("no acceptable authentication methods"),
    }
    let (host, port) = split_host_port(dst_addr).map_err(|e| anyhow!(e))?;
    let port: u16 = port.parse().with_context(|| format!("port number out of range: {port}"))?;
    let mut request = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            request.push(1);
            request.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            request.push(4);
            request.extend(ip.octets());
        }
        Err(_) => {
            if host.len() > 255 {
                bail!("FQDN too long");
            }
            request.extend([3, host.len() as u8]);
            request.extend(host.as_bytes());
        }
    }
    request.extend(port.to_be_bytes());
    conn.write_all(&request)?;
    conn.flush()?;
    let mut head = [0; 4];
    conn.read_exact(&mut head)?;
    if head[1] != 0 {
        bail!("socks connect to {dst_addr}: {}", socks_reply_text(head[1]));
    }
    // The bound address follows.
    let len = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut n = [0];
            conn.read_exact(&mut n)?;
            usize::from(n[0])
        }
        t => bail!("unknown address type {t}"),
    };
    let mut bound = vec![0; len + 2];
    conn.read_exact(&mut bound)?;
    Ok(())
}

fn env(name: &str) -> String {
    std::env::var(name).or_else(|_| std::env::var(name.to_ascii_lowercase())).unwrap_or_default()
}

/// Go's `http.ProxyFromEnvironment`.
pub(crate) fn proxy_from_environment(url: &Url) -> Result<Option<Url>> {
    let proxy = env(if url.scheme == "https" { "HTTPS_PROXY" } else { "HTTP_PROXY" });
    if proxy.is_empty() || bypasses_proxy(url, &env("NO_PROXY")) {
        return Ok(None);
    }
    let parsed = Url::parse(&proxy).ok().filter(|u| !u.host.is_empty());
    let parsed = match parsed {
        Some(u) => u,
        None => Url::parse(&format!("http://{proxy}"))
            .map_err(|e| anyhow!("invalid proxy address {:?}: {e}", redact::url(&proxy)))?,
    };
    Ok(Some(parsed))
}

/// Whether `url` is local or matched by the `NO_PROXY` list.
fn bypasses_proxy(url: &Url, no_proxy: &str) -> bool {
    let host = url.hostname().to_ascii_lowercase();
    let ip = host.parse::<IpAddr>().ok();
    if host == "localhost" || ip.is_some_and(|ip| ip.is_loopback()) {
        return true;
    }
    no_proxy.split(',').map(str::trim).filter(|p| !p.is_empty()).any(|pattern| {
        if pattern == "*" {
            return true;
        }
        let pattern = pattern.to_ascii_lowercase();
        if let Some((net, bits)) = pattern.split_once('/') {
            return match (ip, net.parse::<IpAddr>(), bits.parse::<u32>()) {
                (Some(IpAddr::V4(a)), Ok(IpAddr::V4(n)), Ok(b @ 0..=32)) => {
                    (u64::from(a.to_bits()) ^ u64::from(n.to_bits())) >> (32 - b) == 0
                }
                (Some(IpAddr::V6(a)), Ok(IpAddr::V6(n)), Ok(b @ 0..=128)) => {
                    b == 0 || (a.to_bits() ^ n.to_bits()) >> (128 - b) == 0
                }
                _ => false,
            };
        }
        let (pattern, port) = match split_host_port(&pattern) {
            Ok((h, p)) => (h.to_owned(), Some(p.to_owned())),
            Err(_) => (pattern, None),
        };
        if port.is_some_and(|p| p != url.port()) {
            return false;
        }
        // "example.com" also matches subdomains; ".example.com" only them.
        let suffix = pattern.strip_prefix('*').unwrap_or(&pattern);
        match suffix.strip_prefix('.') {
            Some(_) => host.ends_with(suffix),
            None => host == suffix || host.ends_with(&format!(".{suffix}")),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_no_proxy() {
        let f = |url: &str, list: &str| bypasses_proxy(&Url::parse(url).unwrap(), list);
        assert!(f("http://localhost:1/", ""));
        assert!(f("http://10.1.2.3/", "10.0.0.0/8"));
        assert!(f("http://a.b.com/", "x.org, .b.com"));
        assert!(f("http://b.com:81/", "b.com:81"));
        assert!(!f("http://b.com/", ".b.com"));
        assert!(!f("http://ab.com/", "b.com"));
    }
}
