//! Least-loaded balancing over the backends behind a `dns+` or `srv+` host.
use std::io::{self, Read};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use esm_runtime::{clock, errorf, panicf};
use parking_lot::RwLock;

use crate::client::{Request, Response, RoundTripper};
use crate::netutil::{self, dns, is_trivial_network_error, join_host_port, split_host_port};
use crate::url::Url;

const BROKEN_BACKEND_SECS: u64 = 5;
const DISCOVERY_INTERVAL_SECS: u64 = 10;

#[derive(Clone, Copy)]
enum Discovery {
    Dns,
    Srv { default_port: &'static str },
}

/// Wraps `origin` to balance requests over the backends of `url` if its host starts with
/// `dns+` or `srv+`; returns the URL to request, without that prefix.
pub fn new_load_balancer_transport(origin: Arc<dyn RoundTripper>, url: &Url) -> (Arc<dyn RoundTripper>, Url) {
    let mut modified = url.clone();
    let default_port = if url.scheme == "https" { "443" } else { "80" };
    let discovery = if url.host.starts_with("dns+") {
        Discovery::Dns
    } else if url.host.starts_with("srv+") {
        Discovery::Srv { default_port }
    } else {
        return (origin, modified);
    };
    modified.host.drain(..4);
    let (host, port) = match split_host_port(&modified.host) {
        Ok((h, p)) => (h.to_owned(), p.to_owned()),
        Err(_) => (modified.host.clone(), default_port.to_owned()),
    };
    let t = LoadBalancer {
        transport: origin,
        host,
        port,
        discovery,
        next_discovery: AtomicU64::new(0),
        discovering: AtomicBool::new(false),
        backends: RwLock::new(None),
    };
    t.discover();
    (Arc::new(t), modified)
}

struct Backend {
    addr: String,
    /// The `Host` header for this backend; empty to take it from the request URL.
    host: String,
    concurrent_requests: AtomicI32,
    broken_deadline: AtomicU64,
}

impl Backend {
    fn new(addr: String, host: String) -> Arc<Self> {
        Arc::new(Self { addr, host, concurrent_requests: AtomicI32::new(0), broken_deadline: AtomicU64::new(0) })
    }

    fn is_broken(&self) -> bool {
        let deadline = self.broken_deadline.load(Ordering::Relaxed);
        deadline != 0 && clock::now_secs() < deadline
    }
}

/// Counts a request against its backend until dropped.
struct Lease(Arc<Backend>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.concurrent_requests.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Backends {
    backends: Vec<Arc<Backend>>,
    /// Spreads the load among idle backends.
    next: AtomicU32,
}

impl Backends {
    fn lease(b: &Arc<Backend>) -> Lease {
        b.concurrent_requests.fetch_add(1, Ordering::AcqRel);
        Lease(Arc::clone(b))
    }

    fn least_loaded(&self) -> Lease {
        let all = &self.backends;
        let len = all.len() as u32;
        if len == 1 {
            return Self::lease(&all[0]);
        }
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let advance = |idx: u32| {
            let _ = self.next.compare_exchange(n.wrapping_add(1), idx + 1, Ordering::Relaxed, Ordering::Relaxed);
        };
        for i in 0..len {
            let idx = n.wrapping_add(i) % len;
            let b = &all[idx as usize];
            if b.is_broken() {
                continue;
            }
            // The load avoids the cost of a CAS on busy backends.
            if b.concurrent_requests.load(Ordering::Acquire) == 0
                && b.concurrent_requests.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed).is_ok()
            {
                advance(idx);
                return Lease(Arc::clone(b));
            }
        }
        let mut min_idx = n % len;
        let mut min = all[min_idx as usize].concurrent_requests.load(Ordering::Acquire);
        for i in 1..len {
            let idx = n.wrapping_add(i) % len;
            let b = &all[idx as usize];
            if b.is_broken() {
                continue;
            }
            let requests = b.concurrent_requests.load(Ordering::Acquire);
            if requests < min || all[min_idx as usize].is_broken() {
                min_idx = idx;
                min = requests;
            }
        }
        let best = &all[min_idx as usize];
        // If all backends are broken, the first one is used.
        if best.is_broken() {
            return Self::lease(&all[0]);
        }
        let lease = Self::lease(best);
        advance(min_idx);
        lease
    }
}

struct LoadBalancer {
    transport: Arc<dyn RoundTripper>,
    host: String,
    port: String,
    discovery: Discovery,
    next_discovery: AtomicU64,
    discovering: AtomicBool,
    backends: RwLock<Option<Arc<Backends>>>,
}

impl LoadBalancer {
    fn get_backends(&self) -> Option<Arc<Backends>> {
        if clock::now_secs() >= self.next_discovery.load(Ordering::Acquire)
            && !self.discovering.swap(true, Ordering::AcqRel)
        {
            self.discover();
        }
        self.backends.read().clone()
    }

    fn discover(&self) {
        let result = match self.discovery {
            Discovery::Dns => discover_dns(&self.host, &self.port),
            Discovery::Srv { default_port } => discover_srv(&self.host, &self.port, default_port),
        };
        match result {
            Ok(mut backends) => {
                backends.sort_by(|a, b| a.addr.cmp(&b.addr));
                let unchanged = self
                    .backends
                    .read()
                    .as_ref()
                    .is_some_and(|prev| prev.backends.iter().map(|b| &b.addr).eq(backends.iter().map(|b| &b.addr)));
                if !unchanged {
                    *self.backends.write() = Some(Arc::new(Backends { backends, next: AtomicU32::new(0) }));
                }
            }
            Err(err) => errorf!("cannot discover backends: {err:#}, retry in {DISCOVERY_INTERVAL_SECS}s"),
        }
        self.next_discovery.store(clock::now_secs() + DISCOVERY_INTERVAL_SECS, Ordering::Release);
        self.discovering.store(false, Ordering::Release);
    }
}

fn discover_dns(host: &str, port: &str) -> Result<Vec<Arc<Backend>>> {
    let addrs =
        dns::resolver().lookup_ip(host).with_context(|| format!("failed to lookupIPAddr for host: {host:?}"))?;
    Ok(addrs
        .into_iter()
        .filter(|ip| {
            netutil::tcp6_enabled()
                || match ip {
                    IpAddr::V4(_) => true,
                    IpAddr::V6(ip) => ip.to_ipv4_mapped().is_some(),
                }
        })
        .map(|ip| {
            let ip = ip.to_canonical().to_string();
            let addr = if port.is_empty() { ip } else { join_host_port(&ip, port) };
            Backend::new(addr, String::new())
        })
        .collect())
}

fn discover_srv(host: &str, port: &str, default_port: &str) -> Result<Vec<Arc<Backend>>> {
    let records =
        dns::resolver().lookup_srv(host).with_context(|| format!("failed to LookupSRV records for host: {host:?}"))?;
    Ok(records
        .into_iter()
        .map(|r| {
            let port = if r.port > 0 { r.port.to_string() } else { port.to_owned() };
            let addr = join_host_port(&r.target, &port);
            // Proxies and TLS servers usually route by the target name, not by the SRV name.
            let mut host = r.target.strip_suffix('.').unwrap_or(&r.target).to_owned();
            if port != default_port {
                host = join_host_port(&host, &port);
            }
            Backend::new(addr, host)
        })
        .collect())
}

/// A response body which releases its backend when dropped.
struct Leased(Box<dyn Read + Send>, #[allow(dead_code)] Lease);

impl Read for Leased {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl RoundTripper for LoadBalancer {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        let backends = self.get_backends().filter(|b| !b.backends.is_empty());
        let Some(backends) = backends else { bail!("no backends found for hostname={:?}", self.host) };
        let mut last_err = None;
        for _ in 0..backends.backends.len() {
            let lease = backends.least_loaded();
            let backend = Arc::clone(&lease.0);
            let mut r = request.clone();
            r.url.host.clone_from(&backend.addr);
            // An explicitly set Host is kept.
            if request.host.is_empty() || request.host == request.url.host {
                r.host = if backend.host.is_empty() { request.url.host.clone() } else { backend.host.clone() };
            }
            match self.transport.round_trip(&r) {
                Ok(mut response) => {
                    response.body = Box::new(Leased(response.body, lease));
                    return Ok(response);
                }
                Err(err) => {
                    backend.broken_deadline.store(clock::now_secs() + BROKEN_BACKEND_SECS, Ordering::Relaxed);
                    let trivial = is_trivial_network_error(&format!("{err:#}"));
                    let err = err.context(format!("backend: {:?} error", backend.addr));
                    if !trivial {
                        return Err(err);
                    }
                    last_err = Some(err);
                }
            }
        }
        match last_err {
            Some(err) => Err(err.context("all backends are unavailable")),
            None => panicf!("BUG: no backend was tried"),
        }
    }
}

#[cfg(test)]
mod tests;
