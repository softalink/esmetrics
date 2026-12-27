//! Backends of a `url_prefix` with load balancing and health checks.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Mutex, RwLock};
use vm_http::netutil::{dial_tcp, join_host_port};
use vm_http::url::Url;
use vm_runtime::gofmt::{Quoted, format_duration};
use vm_runtime::{redact, warnf};
use yaml_rust2::Yaml;

use super::flags;
use super::jwt_users::has_any_placeholders;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum LoadBalancingPolicy {
    #[default]
    LeastLoaded,
    FirstAvailable,
}

impl LoadBalancingPolicy {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            // An empty string is equivalent to least_loaded
            "" | "least_loaded" => Ok(Self::LeastLoaded),
            "first_available" => Ok(Self::FirstAvailable),
            _ => bail!("unexpected load_balancing_policy: {}; want least_loaded or first_available", Quoted(s)),
        }
    }
}

/// The `url_prefix` of the config.
#[derive(Default)]
pub(super) struct UrlPrefix {
    /// Requests are tried again at other backends for these response status codes.
    pub retry_status_codes: Option<Vec<i64>>,
    pub load_balancing_policy: LoadBalancingPolicy,
    /// The client query args which are merged with the ones of the backend. The others are replaced for security reasons.
    pub merge_query_args: Vec<String>,
    /// How many parts of the request path to drop.
    pub drop_src_path_prefix_parts: i64,
    /// The backends from the config.
    pub bus_original: Vec<Url>,
    /// Balances the load among the backends.
    pub(super) n: AtomicU32,
    /// The current backends, which change if `discover_backend_ips` is set.
    pub(super) bus: RwLock<Arc<BackendUrls>>,
    /// Whether the IPs of `bus_original` are discovered periodically.
    pub discover_backend_ips: bool,
    pub(super) next_discovery_deadline: AtomicU64,
}

impl PartialEq for UrlPrefix {
    fn eq(&self, other: &Self) -> bool {
        self.bus_original == other.bus_original
    }
}

impl UrlPrefix {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let urls = match v {
            Yaml::Array(items) if items.is_empty() => bail!("`url_prefix` must contain at least a single url"),
            Yaml::Array(items) => items
                .iter()
                .map(|item| match item {
                    Yaml::String(s) | Yaml::Real(s) => Ok(s.as_str()),
                    _ => bail!("`url_prefix` must contain array of strings"),
                })
                .collect::<Result<Vec<_>>>()?,
            Yaml::String(s) | Yaml::Real(s) => vec![s.as_str()],
            _ => bail!("unexpected type for `url_prefix`; want string or []string"),
        };
        Self::new(&urls)
    }

    pub fn new(urls: &[&str]) -> Result<Self> {
        let parse =
            |u: &&str| Url::parse(u).with_context(|| format!("cannot unmarshal {} into url", Quoted(&redact::url(u))));
        let bus_original = urls.iter().map(parse).collect::<Result<Vec<_>>>()?;
        let bus = RwLock::new(Arc::new(BackendUrls::new(bus_original.iter().cloned())));
        Ok(UrlPrefix { bus_original, bus, ..Self::default() })
    }

    /// Checks the URLs of the backends.
    pub fn sanitize_and_initialize(&mut self) -> Result<()> {
        for url in &self.bus_original {
            if url.scheme != "http" && url.scheme != "https" {
                bail!(
                    "unsupported scheme for `url_prefix: {}`: {}; must be `http` or `https`",
                    Quoted(&url.redacted()),
                    Quoted(&url.scheme)
                );
            }
            if url.host.is_empty() {
                bail!("missing hostname in `url_prefix {}`", Quoted(&url.host));
            }
        }
        *self.bus.get_mut() = Arc::new(BackendUrls::new(self.bus_original.iter().cloned()));
        Ok(())
    }

    pub fn stop_health_checks(&self) {
        let bus = Arc::clone(&self.bus.read());
        bus.checks.stop();
    }

    pub fn backends_count(&self) -> usize {
        self.bus.read().urls.len()
    }

    /// The backend for the next request according to the load balancing policy; `None` if there are no backends.
    pub fn backend_url(&self) -> Option<BackendLease> {
        self.discover_backend_addrs_if_needed();
        let bus = Arc::clone(&self.bus.read());
        let url = match self.load_balancing_policy {
            LoadBalancingPolicy::FirstAvailable => first_available(&bus.urls)?,
            LoadBalancingPolicy::LeastLoaded => least_loaded(&bus.urls, &self.n)?,
        };
        Some(BackendLease { url: Arc::clone(url), checks: Arc::clone(&bus.checks) })
    }
}

/// The threads which check broken backends.
pub(super) struct HealthChecks {
    /// `None` after the stop.
    stop: Mutex<Option<Sender<()>>>,
    stopped: Receiver<()>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl HealthChecks {
    fn new() -> Self {
        let (stop, stopped) = crossbeam_channel::bounded(0);
        HealthChecks { stop: Mutex::new(Some(stop)), stopped, threads: Mutex::default() }
    }

    fn run(&self, url: &Arc<BackendUrl>) {
        let is_stopped = self.stop.lock();
        if is_stopped.is_none() {
            return;
        }
        let mut threads = self.threads.lock();
        threads.retain(|t| !t.is_finished());
        let (backend, stopped) = (Arc::clone(url), self.stopped.clone());
        let check = std::thread::Builder::new().name("health-check".to_owned()).spawn(move || {
            backend.run_health_check(&stopped);
            backend.broken.store(false, Ordering::Release);
        });
        match check {
            Ok(thread) => threads.push(thread),
            Err(err) => {
                // Without the check, the backend must stay in use.
                url.broken.store(false, Ordering::Release);
                warnf!("cannot start the health check of {}: {}", url.url.redacted(), err);
            }
        }
    }

    pub fn stop(&self) {
        drop(self.stop.lock().take());
        for thread in std::mem::take(&mut *self.threads.lock()) {
            let _ = thread.join();
        }
    }
}

/// The backends in use.
pub(super) struct BackendUrls {
    pub urls: Vec<Arc<BackendUrl>>,
    pub checks: Arc<HealthChecks>,
}

impl Default for BackendUrls {
    fn default() -> Self {
        Self::new([])
    }
}

impl BackendUrls {
    pub fn new(urls: impl IntoIterator<Item = Url>) -> Self {
        let urls = urls.into_iter().map(|url| Arc::new(BackendUrl::new(url))).collect();
        BackendUrls { urls, checks: Arc::new(HealthChecks::new()) }
    }
}

pub(super) struct BackendUrl {
    pub broken: AtomicBool,
    pub concurrent_requests: AtomicI32,
    pub url: Url,
    pub has_placeholders: bool,
}

impl BackendUrl {
    pub fn new(url: Url) -> Self {
        BackendUrl {
            broken: AtomicBool::new(false),
            concurrent_requests: AtomicI32::new(0),
            has_placeholders: has_any_placeholders(&url),
            url,
        }
    }

    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }

    fn get(&self) {
        self.concurrent_requests.fetch_add(1, Ordering::AcqRel);
    }

    fn put(&self) {
        self.concurrent_requests.fetch_sub(1, Ordering::AcqRel);
    }

    fn requests(&self) -> i32 {
        self.concurrent_requests.load(Ordering::Acquire)
    }

    /// Returns once the backend accepts connections again, or on `stopped`.
    fn run_health_check(&self, stopped: &Receiver<()>) {
        let port = if self.url.port().is_empty() { "80" } else { self.url.port() };
        let addr = join_host_port(self.url.hostname(), port);
        let fail_timeout = *flags::FAIL_TIMEOUT.get();
        while vm_util::timeutil::wait_or_stop(fail_timeout.max(Duration::from_millis(1)), stopped) {
            // Verify network connectivity via TCP dial before marking backend healthy.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9997
            match dial_tcp(&addr, Duration::from_secs(1)) {
                Ok(_) => return,
                Err(err) => warnf!(
                    "ignoring the backend at {} for {} because of dial error: {}",
                    addr,
                    format_duration(fail_timeout),
                    err
                ),
            }
        }
    }
}

/// A backend serving a request. Dropping it ends the request for the load balancer.
pub(super) struct BackendLease {
    url: Arc<BackendUrl>,
    checks: Arc<HealthChecks>,
}

impl BackendLease {
    /// Takes the backend out of the load balancing until it is reachable.
    pub fn set_broken(&self) {
        if self.url.broken.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.checks.run(&self.url);
        }
    }
}

impl std::ops::Deref for BackendLease {
    type Target = BackendUrl;

    fn deref(&self) -> &BackendUrl {
        &self.url
    }
}

impl Drop for BackendLease {
    fn drop(&mut self) {
        self.url.put();
    }
}

/// The first backend which isn't broken. If all are broken, returns the first one, as trying it could increase the
/// success rate of the requests.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10837#issuecomment-4307050980>
pub(super) fn first_available(urls: &[Arc<BackendUrl>]) -> Option<&Arc<BackendUrl>> {
    let url = urls.iter().find(|u| !u.is_broken()).or(urls.first())?;
    url.get();
    Some(url)
}

/// The backend which isn't broken and has the lowest number of concurrent requests. If all are broken, returns the first one.
pub(super) fn least_loaded<'a>(urls: &'a [Arc<BackendUrl>], counter: &AtomicU32) -> Option<&'a Arc<BackendUrl>> {
    let first = urls.first()?;
    if urls.len() == 1 {
        first.get();
        return Some(first);
    }
    let len = urls.len() as u32;
    let n = counter.fetch_add(1, Ordering::AcqRel);
    // The next request continues after the chosen backend.
    let advance = |idx: u32| {
        let _ = counter.compare_exchange(n.wrapping_add(1), idx + 1, Ordering::AcqRel, Ordering::Acquire);
    };
    let order = (0..len).map(|i| n.wrapping_add(i) % len);

    for idx in order.clone() {
        let url = &urls[idx as usize];
        // The load in front of the exchange avoids its overhead for busy backends.
        if !url.is_broken()
            && url.requests() == 0
            && url.concurrent_requests.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok()
        {
            advance(idx);
            return Some(url);
        }
    }

    // All the backends are busy, so return the one with the minimum number of requests. The first one wins a tie.
    let healthy = order.filter(|&idx| !urls[idx as usize].is_broken());
    let Some(idx) = healthy.min_by_key(|&idx| urls[idx as usize].requests()) else {
        first.get();
        return Some(first);
    };
    urls[idx as usize].get();
    advance(idx);
    Some(&urls[idx as usize])
}
