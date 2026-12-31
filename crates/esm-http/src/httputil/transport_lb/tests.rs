use std::collections::BTreeMap;
use std::io;

use parking_lot::Mutex;

use super::*;
use crate::netutil::dns::{MxRecord, Resolver, SrvRecord};

#[derive(Default)]
struct TestRemoteServer {
    requests_per_host: Mutex<BTreeMap<String, usize>>,
    host_headers: Mutex<BTreeMap<String, String>>,
}

impl RoundTripper for TestRemoteServer {
    fn round_trip(&self, r: &Request) -> Result<Response> {
        *self.requests_per_host.lock().entry(r.url.host.clone()).or_default() += 1;
        self.host_headers.lock().insert(r.url.host.clone(), r.effective_host().to_owned());
        Ok(Response::new(200, Vec::new()))
    }
}

#[derive(Clone, Default)]
struct TestDnsResolver {
    ips: Vec<IpAddr>,
    srvs: Vec<SrvRecord>,
}

impl Resolver for TestDnsResolver {
    fn lookup_srv(&self, name: &str) -> io::Result<Vec<SrvRecord>> {
        if self.srvs.is_empty() {
            return Err(io::Error::other(format!("unexpected LookupSRV call for name={name:?}")));
        }
        Ok(self.srvs.clone())
    }

    fn lookup_ip(&self, _: &str) -> io::Result<Vec<IpAddr>> {
        Ok(self.ips.clone())
    }

    fn lookup_mx(&self, name: &str) -> io::Result<Vec<MxRecord>> {
        Err(io::Error::other(format!("unexpected LookupMX call for name={name:?}")))
    }
}

/// The resolver is process-wide.
static RESOLVER_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn loadbalancer_transport() {
    let _lock = RESOLVER_LOCK.lock();
    let f = |discovered_ips: &[&str]| {
        let resolver =
            TestDnsResolver { ips: discovered_ips.iter().map(|s| s.parse().unwrap()).collect(), srvs: Vec::new() };
        let original = dns::set_resolver(Arc::new(resolver));
        let server = Arc::new(TestRemoteServer::default());
        let url = Url::parse("http://dns+vmsingle.example.com:8429/api/v1/write").unwrap();
        let (lb, url) = new_load_balancer_transport(server.clone(), &url);
        let request = Request::from_url("GET", url);
        if discovered_ips.is_empty() {
            assert!(lb.round_trip(&request).is_err(), "expected no backends found error");
        } else {
            let expected_requests_per_host = 2;
            for _ in 0..discovered_ips.len() * expected_requests_per_host {
                drop(lb.round_trip(&request).unwrap());
            }
            let requests = server.requests_per_host.lock();
            for ip in discovered_ips {
                let host_port = join_host_port(ip, "8429");
                assert_eq!(requests.get(&host_port), Some(&expected_requests_per_host), "{host_port}");
            }
        }
        dns::set_resolver(original);
    };
    f(&["1.1.1.1"]);
    f(&["1.1.1.1", "2.2.2.2", "5.5.5.5"]);
    // empty backends, expecting error
    f(&[]);
}

#[test]
fn loadbalancer_transport_host_header() {
    let _lock = RESOLVER_LOCK.lock();
    let f = |raw_url: &str, request_host: &str, resolver: &TestDnsResolver, expected: &[(&str, &str)]| {
        let original = dns::set_resolver(Arc::new(resolver.clone()));
        let server = Arc::new(TestRemoteServer::default());
        let (lb, url) = new_load_balancer_transport(server.clone(), &Url::parse(raw_url).unwrap());
        for _ in 0..expected.len() {
            let mut request = Request::from_url("GET", url.clone());
            request.host = request_host.to_owned();
            drop(lb.round_trip(&request).unwrap());
        }
        let expected: BTreeMap<String, String> =
            expected.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        assert_eq!(*server.host_headers.lock(), expected);
        dns::set_resolver(original);
    };

    let srv = |target: &str, port| SrvRecord { target: target.to_owned(), port, priority: 0, weight: 0 };
    let srv_resolver = TestDnsResolver {
        ips: Vec::new(),
        srvs: vec![
            srv("vmserver1.example.com.", 8428),
            srv("vmserver2.example.com.", 8429),
            srv("vmserver3.example.com.", 80),
        ],
    };

    // SRV backends get the Host header from the SRV target
    f(
        "http://srv+_vmtest/api/v1/write",
        "",
        &srv_resolver,
        &[
            ("vmserver1.example.com.:8428", "vmserver1.example.com:8428"),
            ("vmserver2.example.com.:8429", "vmserver2.example.com:8429"),
            ("vmserver3.example.com.:80", "vmserver3.example.com"),
        ],
    );

    // port 80 is kept, since it is not the default port for https
    f(
        "https://srv+_vmtest/api/v1/write",
        "",
        &srv_resolver,
        &[
            ("vmserver1.example.com.:8428", "vmserver1.example.com:8428"),
            ("vmserver2.example.com.:8429", "vmserver2.example.com:8429"),
            ("vmserver3.example.com.:80", "vmserver3.example.com:80"),
        ],
    );

    // explicitly set Host header has priority over SRV target
    f(
        "http://srv+_vmtest/api/v1/write",
        "custom.example.com",
        &srv_resolver,
        &[
            ("vmserver1.example.com.:8428", "custom.example.com"),
            ("vmserver2.example.com.:8429", "custom.example.com"),
            ("vmserver3.example.com.:80", "custom.example.com"),
        ],
    );

    // DNS backends get the Host header from the request url
    let dns_resolver = TestDnsResolver { ips: vec!["1.1.1.1".parse().unwrap()], srvs: Vec::new() };
    f(
        "http://dns+vmsingle.example.com:8429/api/v1/write",
        "",
        &dns_resolver,
        &[("1.1.1.1:8429", "vmsingle.example.com:8429")],
    );
}
