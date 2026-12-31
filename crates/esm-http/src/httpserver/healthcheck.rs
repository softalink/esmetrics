//! `-healthcheck`, for Docker images without curl.
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use esm_runtime::{errorf, flag};

use crate::netutil;
use crate::netutil::unix::UnixStream;

flag!(
    HEALTHCHECK: bool,
    "healthcheck",
    false,
    "Whether to check that the running process accepts connections at -httpListenAddr and exit. The exit code is non-zero if the check fails. This is useful for Docker HEALTHCHECK in images without curl or wget. Pass the same -httpListenAddr as the checked process has"
);

/// Exits if `-healthcheck` is set: successfully if one of `addrs` accepts connections.
pub fn check_health(addrs: &[String]) {
    if !*HEALTHCHECK.get() {
        return;
    }
    if let Err(err) = check_health_addrs(addrs) {
        errorf!("healthcheck failed: {err:#}");
        // Docker HEALTHCHECK expects exit code 1 on failure.
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn check_health_addrs(addrs: &[String]) -> Result<()> {
    let mut result = Ok(());
    for addr in addrs {
        result = check_one(addr);
        if result.is_ok() {
            break;
        }
    }
    result
}

fn check_one(addr: &str) -> Result<()> {
    if let Some(path) = addr.strip_prefix("unix:") {
        UnixStream::connect(path).with_context(|| format!("dial unix {path}"))?;
        return Ok(());
    }
    // An empty or unspecified host connects to the local system.
    let dial = match addr.strip_prefix(':') {
        Some(port) => format!("127.0.0.1:{port}"),
        None => addr.to_owned(),
    };
    let target = dial
        .to_socket_addrs()?
        .find(|a| netutil::tcp6_enabled() || a.is_ipv4())
        .ok_or_else(|| anyhow!("no addresses for {addr}"))?;
    TcpStream::connect_timeout(&target, Duration::from_secs(5)).with_context(|| format!("dial {addr}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::netutil::unix::UnixListener;
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn check_health() {
        // The address has an empty host such as ":8428", like -httpListenAddr usually has.
        let listen = || {
            let ln = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = ln.local_addr().unwrap().port();
            (ln, format!(":{port}"))
        };
        let (_ln, addr) = listen();
        let (closed, closed_addr) = listen();
        drop(closed);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("http.sock");
        let _unix = UnixListener::bind(&path).unwrap();
        let unix_addr = format!("unix:{}", path.display());

        let f = |addrs: &[&String], expected: bool| {
            let addrs: Vec<String> = addrs.iter().map(|a| (*a).clone()).collect();
            let result = check_health_addrs(&addrs);
            assert_eq!(result.is_ok(), expected, "{addrs:?}: {result:?}");
        };
        f(&[&unix_addr], true);
        f(&[&closed_addr], false);
        // a single available address is enough
        f(&[&closed_addr, &addr], true);
    }
}
