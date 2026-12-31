//! The resolver used by SRV dialing, load balancing and DNS service discovery.
//! `std` only resolves addresses, so SRV and MX records are queried over DNS here.
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use parking_lot::RwLock;

#[derive(Clone, Debug, PartialEq)]
pub struct SrvRecord {
    /// The target name, with the trailing dot.
    pub target: String,
    pub port: u16,
    pub priority: u16,
    pub weight: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MxRecord {
    pub host: String,
    pub pref: u16,
}

pub trait Resolver: Send + Sync {
    fn lookup_srv(&self, name: &str) -> io::Result<Vec<SrvRecord>>;
    fn lookup_ip(&self, host: &str) -> io::Result<Vec<IpAddr>>;
    fn lookup_mx(&self, name: &str) -> io::Result<Vec<MxRecord>>;
}

static RESOLVER: LazyLock<RwLock<Arc<dyn Resolver>>> = LazyLock::new(|| RwLock::new(Arc::new(SystemResolver)));

/// The default resolver.
pub fn resolver() -> Arc<dyn Resolver> {
    Arc::clone(&RESOLVER.read())
}

/// Replaces the default resolver, returning the previous one.
pub fn set_resolver(r: Arc<dyn Resolver>) -> Arc<dyn Resolver> {
    std::mem::replace(&mut *RESOLVER.write(), r)
}

const TYPE_MX: u16 = 15;
const TYPE_SRV: u16 = 33;
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

struct SystemResolver;

impl Resolver for SystemResolver {
    fn lookup_ip(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        Ok((host, 0).to_socket_addrs()?.map(|a| a.ip()).collect())
    }

    fn lookup_srv(&self, name: &str) -> io::Result<Vec<SrvRecord>> {
        let mut records: Vec<SrvRecord> = query(name, TYPE_SRV)?
            .into_iter()
            .filter_map(|(msg, at)| {
                Some(SrvRecord {
                    priority: be16(&msg, at)?,
                    weight: be16(&msg, at + 2)?,
                    port: be16(&msg, at + 4)?,
                    target: read_name(&msg, at + 6)?.0,
                })
            })
            .collect();
        records.sort_by_key(|r| (r.priority, r.weight));
        Ok(records)
    }

    fn lookup_mx(&self, name: &str) -> io::Result<Vec<MxRecord>> {
        let mut records: Vec<MxRecord> = query(name, TYPE_MX)?
            .into_iter()
            .filter_map(|(msg, at)| Some(MxRecord { pref: be16(&msg, at)?, host: read_name(&msg, at + 2)?.0 }))
            .collect();
        records.sort_by_key(|r| r.pref);
        Ok(records)
    }
}

fn nameservers() -> Vec<SocketAddr> {
    #[cfg(unix)]
    let ips = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    #[cfg(unix)]
    let ips = ips
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .filter_map(|ip| ip.trim().parse::<IpAddr>().ok());
    #[cfg(windows)]
    let ips = esm_runtime::os::dns_servers().unwrap_or_default().into_iter();
    let mut servers: Vec<SocketAddr> = ips.map(|ip| SocketAddr::new(ip, 53)).collect();
    if servers.is_empty() {
        servers.push(SocketAddr::from(([127, 0, 0, 1], 53)));
    }
    servers
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn build_query(name: &str, qtype: u16, id: u16) -> io::Result<Vec<u8>> {
    let mut q = Vec::with_capacity(32 + name.len());
    q.extend(id.to_be_bytes());
    // Recursion desired, one question.
    q.extend([0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(invalid(format!("invalid domain name {name:?}")));
        }
        q.push(label.len() as u8);
        q.extend(label.as_bytes());
    }
    q.push(0);
    q.extend(qtype.to_be_bytes());
    q.extend(1u16.to_be_bytes());
    Ok(q)
}

/// Returns the message and the data offset of every answer of type `qtype`.
fn query(name: &str, qtype: u16) -> io::Result<Vec<(Arc<[u8]>, usize)>> {
    let id: u16 = rand::random();
    let q = build_query(name, qtype, id)?;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no nameservers");
    for server in nameservers() {
        match exchange(&q, server, id) {
            Ok(msg) => return parse_answers(msg.into(), qtype, name),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn exchange(q: &[u8], server: SocketAddr, id: u16) -> io::Result<Vec<u8>> {
    let socket = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
    socket.set_read_timeout(Some(QUERY_TIMEOUT))?;
    socket.connect(server)?;
    socket.send(q)?;
    let mut buf = vec![0; 4096];
    let msg = loop {
        let n = socket.recv(&mut buf)?;
        if n >= 12 && be16(&buf, 0) == Some(id) {
            break buf[..n].to_vec();
        }
    };
    // A truncated answer is fetched again over TCP.
    if msg[2] & 0x02 == 0 {
        return Ok(msg);
    }
    let mut conn = TcpStream::connect_timeout(&server, QUERY_TIMEOUT)?;
    conn.set_read_timeout(Some(QUERY_TIMEOUT))?;
    let mut framed = (q.len() as u16).to_be_bytes().to_vec();
    framed.extend(q);
    conn.write_all(&framed)?;
    let mut len = [0; 2];
    conn.read_exact(&mut len)?;
    let mut msg = vec![0; usize::from(u16::from_be_bytes(len))];
    conn.read_exact(&mut msg)?;
    Ok(msg)
}

fn be16(msg: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(msg.get(at..at + 2)?.try_into().ok()?))
}

/// Reads a possibly compressed name; returns it and the offset after it.
fn read_name(msg: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    // Bounds the number of compression pointers followed.
    for _ in 0..128 {
        let len = usize::from(*msg.get(at)?);
        if len & 0xc0 == 0xc0 {
            end.get_or_insert(at + 2);
            at = usize::from(be16(msg, at)? & 0x3fff);
        } else if len == 0 {
            if name.is_empty() {
                name.push('.');
            }
            return Some((name, end.unwrap_or(at + 1)));
        } else {
            name.push_str(&String::from_utf8_lossy(msg.get(at + 1..at + 1 + len)?));
            name.push('.');
            at += 1 + len;
        }
    }
    None
}

fn parse_answers(msg: Arc<[u8]>, qtype: u16, name: &str) -> io::Result<Vec<(Arc<[u8]>, usize)>> {
    let bad = || invalid("malformed DNS response");
    let rcode = msg.get(3).ok_or_else(bad)? & 0x0f;
    if rcode != 0 {
        let why = if rcode == 3 { "no such host" } else { "server failure" };
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("lookup {name}: {why}")));
    }
    let mut at = 12;
    for _ in 0..be16(&msg, 4).ok_or_else(bad)? {
        at = read_name(&msg, at).ok_or_else(bad)?.1 + 4;
    }
    let mut out = Vec::new();
    for _ in 0..be16(&msg, 6).ok_or_else(bad)? {
        at = read_name(&msg, at).ok_or_else(bad)?.1;
        let rtype = be16(&msg, at).ok_or_else(bad)?;
        let len = usize::from(be16(&msg, at + 8).ok_or_else(bad)?);
        at += 10;
        if rtype == qtype {
            out.push((Arc::clone(&msg), at));
        }
        at += len;
    }
    Ok(out)
}

/// Parses a `groupID/addrX` address into the group and the address.
///
/// The group is empty if `addr` has no such prefix.
pub fn parse_group_addr(addr: &str) -> (&str, &str) {
    if addr.starts_with("file:") {
        return ("", addr);
    }
    addr.split_once('/').unwrap_or(("", addr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_group_addr() {
        let f = |s: &str, group_id: &str, addr: &str| assert_eq!(super::parse_group_addr(s), (group_id, addr), "{s:?}");
        f("", "", "");
        f("foo", "", "foo");
        f("file:/foo/bar", "", "file:/foo/bar");
        f("foo/bar", "foo", "bar");
        f("foo/srv+bar", "foo", "srv+bar");
        f("foo/dns+srv:bar", "foo", "dns+srv:bar");
        f("foo/file:/bar/baz", "foo", "file:/bar/baz");
    }

    #[test]
    fn parses_srv_response() {
        let mut msg = build_query("_a._tcp.example.com", TYPE_SRV, 7).unwrap();
        msg[2] = 0x81;
        msg[7] = 1;
        // The answer name points at the question; the target is compressed too.
        msg.extend([0xc0, 12, 0, 33, 0, 1, 0, 0, 0, 60, 0, 11]);
        msg.extend([0, 1, 0, 2, 0x20, 0xfb, 2, b'v', b'm', 0xc0, 20]);
        let answers = parse_answers(msg.into(), TYPE_SRV, "x").unwrap();
        let (msg, at) = &answers[0];
        assert_eq!(be16(msg, at + 4), Some(8443));
        assert_eq!(read_name(msg, at + 6).unwrap().0, "vm.example.com.");
    }
}
