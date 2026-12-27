//! Ports of `auth_config_test.go`.
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

use vm_http::httpserver::Request;
use vm_http::url::Url;
use vm_runtime::logger;

use super::super::tests::FakeResolver;
use super::super::url_prefix::{BackendUrl, LoadBalancingPolicy, first_available};
use super::*;

mod failure;
mod success;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

pub(in super::super) fn regexs(items: &[&str]) -> Vec<Regex> {
    items.iter().map(|s| Regex::new(s).unwrap()).collect()
}

pub(in super::super) fn url_prefix(urls: &[&str]) -> UrlPrefix {
    UrlPrefix::new(urls).unwrap()
}

pub(in super::super) fn header(s: &str) -> Header {
    Header::from_yaml(&Yaml::String(s.to_owned())).unwrap()
}

pub(in super::super) fn query_arg(s: &str) -> QueryArg {
    QueryArg::new(s).unwrap()
}

fn labels(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn access_log(headers: &[&str], skip_status_codes: &[i64]) -> AccessLog {
    AccessLog { headers: strings(headers), skip_status_codes: skip_status_codes.to_vec() }
}

#[test]
fn parse_auth_config_passes_tls_verification_config() {
    let config = "
users:
- username: foo
  password: bar
  url_prefix: https://aaa/bbb
  max_concurrent_requests: 5
  tls_insecure_skip_verify: true

unauthorized_user:
  url_prefix: http://aaa:343/bbb
  max_concurrent_requests: 5
  tls_insecure_skip_verify: false
";
    let mut ac = parse_auth_config(config.as_bytes()).unwrap();
    let users = parse_auth_config_users(&mut ac).unwrap();
    assert_eq!(users[&basic_auth_token("foo", "bar")].info.tls_insecure_skip_verify, Some(true));
    assert_eq!(ac.unauthorized_user.unwrap().info.tls_insecure_skip_verify, Some(false));
}

#[test]
fn user_info_get_metric_labels() {
    let env = || labels(&[("env", "prod"), ("datacenter", "dc1")]);
    // empty-labels
    let ui = UserInfo { username: "user1".to_owned(), ..Default::default() };
    assert_eq!(ui.metric_labels().unwrap(), r#"{username="user1"}"#);
    // non-empty-username
    let ui = UserInfo { username: "user1".to_owned(), metric_labels: env(), ..Default::default() };
    assert_eq!(ui.metric_labels().unwrap(), r#"{datacenter="dc1",env="prod",username="user1"}"#);
    // non-empty-name
    let ui = UserInfo {
        name: "user1".to_owned(),
        bearer_token: "abc".to_owned(),
        metric_labels: env(),
        ..Default::default()
    };
    assert_eq!(ui.metric_labels().unwrap(), r#"{datacenter="dc1",env="prod",username="user1"}"#);
    // non-empty-bearer-token
    let ui = UserInfo { bearer_token: "abc".to_owned(), metric_labels: env(), ..Default::default() };
    assert_eq!(
        ui.metric_labels().unwrap(),
        r#"{datacenter="dc1",env="prod",username="bearer_token:hash:44BC2CF5AD770999"}"#
    );
    // invalid-label
    let ui = UserInfo { username: "foo".to_owned(), metric_labels: labels(&[(",{", "aaaa")]), ..Default::default() };
    ui.metric_labels().unwrap_err();
}

/// The backends of `up`.
fn backends(up: &UrlPrefix) -> Vec<Arc<BackendUrl>> {
    up.bus.read().urls.clone()
}

#[test]
fn get_least_loaded_backend_url() {
    let mut up = url_prefix(&["http://node1:343", "http://node2:343", "http://node3:343"]);
    up.load_balancing_policy = LoadBalancingPolicy::LeastLoaded;
    let bus = backends(&up);
    let check = |want: [i32; 3]| {
        let got: Vec<_> = bus.iter().map(|b| b.concurrent_requests.load(Ordering::SeqCst)).collect();
        assert_eq!(got, want);
    };
    let get = || std::mem::forget(up.backend_url().unwrap());
    let put = |i: usize| bus[i].concurrent_requests.fetch_sub(1, Ordering::SeqCst);

    get();
    check([1, 0, 0]);

    get();
    check([1, 1, 0]);

    get();
    check([1, 1, 1]);

    put(1);
    put(2);
    check([1, 0, 0]);

    get();
    check([1, 1, 0]);

    put(1);
    get();
    check([1, 0, 1]);

    get();
    get();
    check([1, 1, 2]);

    bus[0].concurrent_requests.fetch_add(2, Ordering::SeqCst);
    bus[2].concurrent_requests.fetch_add(2, Ordering::SeqCst);
    check([3, 1, 4]);

    get();
    check([3, 2, 4]);

    get();
    check([3, 3, 4]);

    get();
    check([4, 3, 4]);

    get();
    check([4, 4, 4]);

    put(0);
    put(2);

    get();
    check([3, 4, 4]);

    get();
    check([4, 4, 4]);
}

#[test]
fn broken_backend() {
    let up = url_prefix(&["http://node1:343", "http://node2:343", "http://node3:343"]);

    // explicitly mark one of the backends as broken
    let leases = [up.backend_url().unwrap(), up.backend_url().unwrap()];
    assert_eq!(leases[1].url.host, "node2:343");
    leases[1].set_broken();
    assert!(backends(&up)[1].is_broken());
    drop(leases);

    // broken backend should never return while there are healthy backends
    for _ in 0..1000 {
        let b = std::mem::ManuallyDrop::new(up.backend_url().unwrap());
        assert!(!b.is_broken(), "unexpected broken backend {}", b.url);
    }
    up.stop_health_checks();
}

fn test_backend_ip_discovery(resolver: &FakeResolver, tcp6: bool, url: &str, expected_host: &str) {
    let mut up = url_prefix(&[url]);
    up.discover_backend_ips = true;
    up.discover_backend_addrs(resolver, tcp6);
    let hosts: Vec<_> = backends(&up).iter().map(|b| b.url.host.clone()).collect();
    assert_eq!(hosts, [expected_host], "{url}");
}

#[test]
fn discover_backend_ips_with_enable_tcp6() {
    // SRV records must return hostname
    // not an IP address
    let resolver = FakeResolver {
        srv: BTreeMap::from([
            ("_vmselect._tcp.selectwithport.", vec![("vmselect.local", 8481)]),
            ("_vmselect._tcp.selectwoport.", vec![("vmselect.local", 0)]),
        ]),
        ips: BTreeMap::from([
            ("vminsert.local", vec!["10.0.10.13"]),
            ("ipv6.vminsert.local", vec!["2607:f8b0:400a:80b::200e"]),
        ]),
    };
    let f = |url: &str, expected_host: &str| test_backend_ip_discovery(&resolver, true, url, expected_host);
    f("http://srv+_vmselect._tcp.selectwithport.:8080", "vmselect.local:8080");
    f("http://srv+_vmselect._tcp.selectwithport.:", "vmselect.local:8481");
    f("http://srv+_vmselect._tcp.selectwoport.:8080", "vmselect.local:8080");
    f("http://srv+_vmselect._tcp.selectwoport.", "vmselect.local:");

    f("http://vminsert.local:8080", "10.0.10.13:8080");
    f("http://vminsert.local", "10.0.10.13:");
    f("http://ipv6.vminsert.local:8080", "[2607:f8b0:400a:80b::200e]:8080");
    f("http://ipv6.vminsert.local", "[2607:f8b0:400a:80b::200e]:");
}

#[test]
fn discover_backend_ips_without_enable_tcp6() {
    let ips = BTreeMap::from([("vminsert.local", vec!["10.0.10.13", "2607:f8b0:400a:80b::200e"])]);
    let resolver = FakeResolver { ips, ..FakeResolver::default() };
    let f = |url: &str, expected_host: &str| test_backend_ip_discovery(&resolver, false, url, expected_host);
    f("http://vminsert.local:8080", "10.0.10.13:8080");
    f("http://vminsert.local", "10.0.10.13:");
}

/// Collects the log lines of the test thread.
#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn log_request() {
    let mut ui = UserInfo { access_log: Some(AccessLog::default()), ..Default::default() };
    let output = Output::default();
    logger::set_output_for_tests(Box::new(output.clone()));

    let mut req = Request::new("GET", "http://localhost:8080/select/0/prometheus").unwrap();
    req.request_uri.clear();
    req.remote_addr.clear();
    req.headers.set("AccountID", "2");
    req.headers.add("AccountID", "3"); // we log the 1st value only. redundant case to guard against future code changes, which may cause the test to fail.
    req.headers.set("Empty-Value-Header", "");
    // Not in the Go test: Go would log the credentials.
    req.headers.set("X-Auth-Token", "hunter2");

    let mut f = |ui: &UserInfo, user: &str, status: u16, millis: u64, expected: &str| {
        output.0.lock().unwrap().clear();
        ui.log_request(&mut req, user, status, Duration::from_millis(millis));
        // Other tests log at the same time.
        let got = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
        if expected.is_empty() {
            assert!(!got.contains("access_log "), "expected empty log, got {got:?}");
        }
        assert!(got.contains(expected), "output\n{got:?}\nshould contain\n{expected:?}");
    };

    f(
        &ui,
        "foo",
        200,
        10,
        r#"access_log request_host="localhost:8080" request_uri="" status_code=200 remote_addr="" user_agent="" referer="" duration_ms=10 username="foo""#,
    );
    f(
        &ui,
        "foo",
        404,
        1000,
        r#"access_log request_host="localhost:8080" request_uri="" status_code=404 remote_addr="" user_agent="" referer="" duration_ms=1000 username="foo""#,
    );

    ui.access_log = Some(AccessLog { skip_status_codes: vec![200], headers: Vec::new() });
    f(&ui, "foo", 200, 10, "");
    f(
        &ui,
        "foo",
        404,
        10,
        r#"access_log request_host="localhost:8080" request_uri="" status_code=404 remote_addr="" user_agent="" referer="" duration_ms=10 username="foo""#,
    );

    let headers = strings(&["AccountID", "Non-Existing-Header", "Empty-Value-Header"]);
    ui.access_log = Some(AccessLog { skip_status_codes: vec![200], headers });
    f(
        &ui,
        "foo",
        404,
        10,
        r#"access_log request_host="localhost:8080" request_uri="" status_code=404 remote_addr="" user_agent="" referer="" duration_ms=10 username="foo" headers.AccountID="2""#,
    );

    ui.access_log = Some(AccessLog { headers: strings(&["x-auth-token"]), ..Default::default() });
    f(&ui, "foo", 404, 10, r#"username="foo" headers.x-auth-token="xxxxx""#);
    logger::reset_output_for_tests();
}

#[test]
fn get_first_available_backend() {
    let f = |broken: &[bool], expected_idx: usize| {
        let bus: Vec<_> = broken
            .iter()
            .enumerate()
            .map(|(i, &broken)| {
                let bu = BackendUrl::new(Url { host: format!("server-{i}"), ..Url::default() });
                bu.broken.store(broken, Ordering::SeqCst);
                Arc::new(bu)
            })
            .collect();
        let bu = first_available(&bus).expect("unexpected missing backend");
        assert_eq!(bu.url.host, format!("server-{expected_idx}"));
    };

    f(&[false, false, false], 0);
    f(&[true, true, false], 2);
    // all backend are broken, then return the first one.
    f(&[true, true, true], 0);
    f(&[true], 0);
}

#[test]
fn discover_backend_ips_lookup_failure() {
    let ips = BTreeMap::from([("backend.valid", vec!["192.0.2.10"])]);
    let resolver = FakeResolver { ips, ..FakeResolver::default() };
    let f = |urls: &[&str], want: &[&str]| {
        let mut up = url_prefix(urls);
        up.discover_backend_ips = true;
        up.discover_backend_addrs(&resolver, false);
        let got: Vec<_> = backends(&up).iter().map(|b| b.url.to_string()).collect();
        assert_eq!(got, want);
    };

    f(&["http://backend.invalid:9428/"], &["http://backend.invalid:9428/"]);
    f(&["https://backend.invalid/"], &["https://backend.invalid/"]);
    f(
        &["http://backend.invalid:9428/", "http://backend.valid:9428/"],
        &["http://backend.invalid:9428/", "http://192.0.2.10:9428/"],
    );
    f(
        &["http://backend.valid:9428/", "http://backend.valid:8481/select"],
        &["http://192.0.2.10:9428/", "http://192.0.2.10:8481/select"],
    );
}
