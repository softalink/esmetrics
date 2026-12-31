//! Discovery of the IPs of backends.
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use esm_http::netutil::dns::{Resolver, resolver};
use esm_http::netutil::{join_host_port, tcp6_enabled};
use esm_http::url::Url;
use esm_runtime::warnf;
use esm_util::fasttime;

use super::flags;
use super::url_prefix::{BackendUrls, UrlPrefix};

/// Looks up the sorted `host:port` addresses of `url`; `None` if this fails.
fn lookup(url: &Url, resolver: &dyn Resolver, tcp6: bool) -> Option<Vec<String>> {
    let (host, port) = (url.hostname(), url.port());
    // The host may have the format 'srv+realhost'.
    let result = if let Some(name) = host.strip_prefix("srv+") {
        resolver.lookup_srv(name).map(|records| {
            let addr = |port: u16, target: &str| match port {
                p if url.port().is_empty() && p > 0 => join_host_port(target, &p.to_string()),
                _ => join_host_port(target, url.port()),
            };
            records.iter().map(|r| addr(r.port, &r.target)).collect::<Vec<_>>()
        })
    } else {
        resolver.lookup_ip(host).map(|ips| {
            let is_usable = |ip: &IpAddr| tcp6 || ip.to_canonical().is_ipv4();
            // Go prints IPv4 addresses mapped to IPv6 as IPv4.
            let addr = |ip: IpAddr| join_host_port(&ip.to_canonical().to_string(), port);
            ips.into_iter().filter(is_usable).map(addr).collect::<Vec<_>>()
        })
    };
    match result {
        Ok(mut addrs) => {
            // Sorted, so that they can be compared with the previous ones.
            addrs.sort();
            Some(addrs)
        }
        Err(err) => {
            let what = if host.starts_with("srv+") { "SRV records" } else { "IPs" };
            warnf!("cannot discover backend {} for {}: {}; use it literally", what, url.redacted(), err);
            None
        }
    }
}

impl UrlPrefix {
    pub fn discover_backend_addrs_if_needed(&self) {
        if self.discover_backend_ips {
            self.discover_backend_addrs(&*resolver(), tcp6_enabled());
        }
    }

    /// Replaces the backends by the discovered ones, unless this was done recently.
    pub(super) fn discover_backend_addrs(&self, resolver: &dyn Resolver, tcp6: bool) {
        let now = fasttime::unix_timestamp();
        let deadline = self.next_discovery_deadline.load(Ordering::Acquire);
        if now < deadline {
            return;
        }
        let interval = (flags::DISCOVER_BACKEND_IPS_INTERVAL.get().as_secs_f64().ceil() as u64).max(1);
        let next = self.next_discovery_deadline.compare_exchange(
            deadline,
            now + interval,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if next.is_err() {
            // Another thread already started the discovery.
            return;
        }

        let mut addrs: HashMap<&str, Option<Vec<String>>> = HashMap::new();
        for url in &self.bus_original {
            addrs.entry(&url.host).or_insert_with(|| lookup(url, resolver, tcp6));
        }
        let mut urls = Vec::new();
        for url in &self.bus_original {
            match addrs.get(url.host.as_str()) {
                Some(Some(addrs)) => urls.extend(addrs.iter().map(|addr| Url { host: addr.clone(), ..url.clone() })),
                _ => urls.push(url.clone()),
            }
        }

        let current = Arc::clone(&self.bus.read());
        if current.urls.len() == urls.len() && current.urls.iter().zip(&urls).all(|(a, b)| a.url == *b) {
            return;
        }
        *self.bus.write() = Arc::new(BackendUrls::new(urls));
        current.checks.stop();
    }
}
