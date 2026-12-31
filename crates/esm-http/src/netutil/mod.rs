//! `lib/netutil`: listeners, dialers, proxy protocol and server TLS config.
mod conn_pool;
mod connslots;
pub mod dns;
mod proxyprotocol;
mod statconn;
mod statdial;
mod stream;
mod tcpdialer;
mod tcplistener;
pub mod tls;
pub mod unix;
mod unixlistener;

pub use conn_pool::{ConnPool, init_concurrent_dial_limit};
pub use connslots::{register_rejected_conns_metrics, report_conn_without_thread};
pub use dns::parse_group_addr;
pub use esm_runtime::os::{shutdown_fd, shutdown_listener, shutdown_write};
pub use proxyprotocol::{ProxyProtocolConn, read_proxy_proto};
pub(crate) use statconn::ConnStats;
pub use statconn::{ConnMetrics, StatStream};
pub use statdial::{DialError, DialFunc, dial_maybe_srv, dial_tcp, is_unix_socket_dial_error, new_stat_dial_func};
pub use stream::{BoxStream, Stream};
pub use tcpdialer::TcpDialer;
pub use tcplistener::{Accepted, TcpListener, enable_ipv6, listen_udp, tcp_network, tcp6_enabled, udp_network};
pub use unixlistener::UnixListener;

/// Whether `err` is a remote side disconnect which isn't worth logging.
pub fn is_trivial_network_error(err: &impl std::fmt::Display) -> bool {
    let s = err.to_string();
    // The first two are Go's texts, the next ones are std's. The texts of Windows depend on its language, the codes don't:
    // WSAECONNABORTED and WSAECONNRESET.
    let texts = [
        "broken pipe",
        "reset by peer",
        "Broken pipe",
        "Connection reset by peer",
        "(os error 10053)",
        "(os error 10054)",
    ];
    texts.iter().any(|t| s.contains(t))
}

/// Go's `net.SplitHostPort`, with its error texts.
pub fn split_host_port(hostport: &str) -> Result<(&str, &str), String> {
    let err = |why: &str| Err(format!("address {hostport}: {why}"));
    let b = hostport.as_bytes();
    let Some(i) = hostport.rfind(':') else { return err("missing port in address") };
    let (host, j, k) = if b[0] == b'[' {
        let Some(end) = hostport.find(']') else { return err("missing ']' in address") };
        if end + 1 == hostport.len() {
            return err("missing port in address");
        }
        if end + 1 != i {
            if b[end + 1] == b':' {
                return err("too many colons in address");
            }
            return err("missing port in address");
        }
        (&hostport[1..end], 1, end + 1)
    } else {
        let host = &hostport[..i];
        if host.contains(':') {
            return err("too many colons in address");
        }
        (host, 0, 0)
    };
    if hostport[j..].contains('[') {
        return err("unexpected '[' in address");
    }
    if hostport[k..].contains(']') {
        return err("unexpected ']' in address");
    }
    Ok((host, &hostport[i + 1..]))
}

/// Go's `net.JoinHostPort`.
pub fn join_host_port(host: &str, port: &str) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// Whether the error of [`split_host_port`] is due to a missing port.
pub fn is_err_missing_port(err: Option<&str>) -> bool {
    err.is_some_and(|e| e.contains("missing port in address"))
}

/// Adds `default_port` to `addr` if it has no port.
pub fn normalize_addr(addr: &str, default_port: u16) -> anyhow::Result<String> {
    let invalid = || anyhow::anyhow!("invalid address {addr:?}; expected format: host:port");
    if addr.contains('/') {
        return Err(invalid());
    }
    match split_host_port(addr) {
        Ok(_) => Ok(addr.to_owned()),
        Err(e) if is_err_missing_port(Some(&e)) => Ok(format!("{addr}:{default_port}")),
        Err(_) => Err(invalid()),
    }
}

/// Whether `s` is `:port`.
fn is_lone_port(s: &str) -> bool {
    s.len() >= 2 && s.strip_prefix(':').is_some_and(|p| p.parse::<i64>().is_ok_and(|p| (0..=65535).contains(&p)))
}

/// Whether `addr` is `a.b.c.d:port`.
fn is_tcp_v4_addr(addr: &str) -> bool {
    let in_range = |s: &str, max: i64| s.parse::<i64>().is_ok_and(|n| (0..max).contains(&n));
    let mut s = addr;
    for _ in 0..3 {
        let Some((octet, rest)) = s.split_once('.') else { return false };
        if !in_range(octet, 1 << 8) {
            return false;
        }
        s = rest;
    }
    s.split_once(':').is_some_and(|(octet, port)| in_range(octet, 1 << 8) && in_range(port, 1 << 16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_err_missing_port() {
        let f = |addr: &str, expected: bool| {
            let err = split_host_port(addr).err();
            assert_eq!(super::is_err_missing_port(err.as_deref()), expected, "{addr:?}");
        };
        f("127.0.0.1", true);
        f("http://127.0.0.1:8080", false);

        f("[::1]", true);
        f("http://[::1]:8080", false);

        f("vmstorage-0", true);
        f("vmstorage-0.svc.cluster.local.", true);
        f("http://vmstorage-0:8080", false);
        f("http://vmstorage-0.svc.cluster.local.:8080", false);
    }

    #[test]
    fn is_lone_port() {
        let f = |s: &str, expected: bool| assert_eq!(super::is_lone_port(s), expected, "{s:?}");
        f(":0", true);
        f(":1", true);
        f(":80", true);
        f(":443", true);
        f(":666", true);
        f(":6969", true);
        f(":8080", true);
        f(":65535", true);

        f(":65536", false);
        f(":99999", false);

        f("80", false);
        f("8080", false);

        f("", false);
        f(":", false);

        f(":123456", false);

        f(":abc", false);
        f(":80a", false);
        f(":12.3", false);
        f(":-1", false);

        f("127.0.0.1:80", false);
        f("[::1]:80", false);

        // IPv6 addresses
        f("[::1]:80", false);
        f("[::]:443", false);
        f("[fe80::1]:8080", false);
        f("[fe80::1]:8080", false);
        f("[2001:db8::1]:9090", false);
        f("2606:4700:4700::1111:80", false);
        f("[fd00::1:2:3]:8428", false);

        // domain names
        f("localhost:80", false);
        f("example.com:443", false);
        f("victoriametrics.com", false);
        f("zombo.com", false);
        f("theonion.com", false);
        f("vmstorage-0:8401", false);
        f("vmstorage-0.svc.cluster.local.:8401", false);
        f("pee-poo.internal:9090", false);

        // full URL
        f(
            "https://fonts.googleapis.com/css2?family=JetBrains+Mono:wght@300;400;500;700&family=Space+Grotesk:wght@400;600;700&display=swap",
            false,
        );

        // random strings
        f("abc", false);
        f("my dog got autism", false);
        f("IDDQD", false);
        f("Galactus", false);
        f("hello:world", false);
        f("12:34:56", false);

        // normal TCPv4 addr
        f("1.2.3.4:5", false);
        f("0.0.0.0:80", false);
        f("1.2.3.4:65535", false);
    }

    #[test]
    fn normalize_addr_success() {
        let f = |addr: &str, port: u16, expected: &str| {
            assert_eq!(normalize_addr(addr, port).unwrap(), expected, "{addr:?}");
        };
        f("127.0.0.1", 80, "127.0.0.1:80");
        f("127.0.0.1:123", 80, "127.0.0.1:123");
        f("[::1]", 80, "[::1]:80");
        f("[::1]:123", 80, "[::1]:123");
        f("vmstorage-0.svc.cluster.local.", 80, "vmstorage-0.svc.cluster.local.:80");
        f("vmstorage-0.svc.cluster.local.:123", 80, "vmstorage-0.svc.cluster.local.:123");
    }

    #[test]
    fn normalize_addr_error() {
        let f = |addr: &str| assert!(normalize_addr(addr, 80).is_err(), "{addr:?}");
        // Invalid number of octets in address
        f("1:2:3:4:5:6:7:8:9:10");
        // Invalid IPv6 address format
        f("::1:2:3:4:5:6:7:8:9");

        // Invalid address format
        f("http://127.0.0.1");
        f("http://127.0.0.1:80");
        f("http://vmstorage-0.svc.cluster.local.");
        f("http://vmstorage-0.svc.cluster.local.:80");
        f("/vmstorage-0.svc.cluster.local.:80");
    }

    #[test]
    fn is_tcpv4_addr() {
        let f = |addr: &str, expected: bool| assert_eq!(is_tcp_v4_addr(addr), expected, "{addr:?}");
        // empty addr
        f("", false);

        // too small number of octets
        f("foobar", false);
        f("1", false);
        f("1.2", false);
        f("1.2.3", false);
        f("1.2.3.", false);

        // non-numeric octets
        f("foo.bar.baz.aaa", false);

        // non-numeric last value
        f("1.2.3.foo", false);

        // negative value
        f("1.2.3.-4", false);

        // missing port
        f("1.2.3.4", false);

        // invalid port
        f("1.2.3.4:foo", false);

        // too big octet
        f("1.2.3.444:5", false);

        // too big port
        f("1.2.3.4:152344", false);

        // IPv6 addresses
        f("[::1]:80", false);
        f("[::]:443", false);
        f("[fe80::1]:8080", false);
        f("[fe80::1]:8080", false);
        f("[2001:db8::1]:9090", false);
        f("2606:4700:4700::1111:80", false);
        f("[fd00::1:2:3]:8428", false);

        // domain names
        f("localhost:80", false);
        f("example.com:443", false);
        f("victoriametrics.com", false);
        f("zombo.com", false);
        f("theonion.com", false);
        f("vmstorage-0:8401", false);
        f("vmstorage-0.svc.cluster.local.:8401", false);
        f("pee-poo.internal:9090", false);

        // full URL
        f(
            "https://fonts.googleapis.com/css2?family=JetBrains+Mono:wght@300;400;500;700&family=Space+Grotesk:wght@400;600;700&display=swap",
            false,
        );

        // random strings
        f("abc", false);
        f("my dog got autism", false);
        f("IDDQD", false);
        f("Galactus", false);
        f("hello:world", false);
        f("12:34:56", false);

        // normal TCPv4 addr
        f("1.2.3.4:5", true);
        f("0.0.0.0:80", true);
        f("1.2.3.4:65535", true);
    }
}
