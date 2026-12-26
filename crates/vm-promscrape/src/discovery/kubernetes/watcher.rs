//! The watchers shared by the `kubernetes_sd_configs`: a [`GroupWatcher`] per API server
//! with its settings, a URL watcher per watched list and an [`ApiWatcher`] per SD config.
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Once};
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::Mutex;
use vm_http::client::{Client as Http, Proxy, Request, Response, RoundTripper};
use vm_http::httputil::new_transport;
use vm_http::netutil::new_stat_dial_func;
use vm_http::promauth::Config as AuthConfig;
use vm_http::url::{Url, query_escape};
use vm_protocol::promutil::Labels;
use vm_runtime::infof;
use vm_runtime::metrics::{Counter, get_or_create_counter, get_or_create_gauge};

use super::namespace::Namespace;
use super::node::Node;
use super::pod::Pod;
use super::service::Service;
use super::types::{Object, ObjectsByKey};
use super::{API_SERVER_TIMEOUT, Selector, USE_HTTP2_CLIENT};
use crate::discovery::ScrapeWorkFunc;
use crate::discoveryutil::{Context, Sockets, dial_func};
use crate::redact::{redact_text, redact_url};
use crate::scrapework::ScrapeWork;

type Swos = BTreeMap<String, Vec<Arc<ScrapeWork>>>;

/// The subscription of one SD config.
pub(crate) struct ApiWatcher {
    id: u64,
    role: String,
    swc_func: ScrapeWorkFunc,
    pub gw: Arc<GroupWatcher>,
    /// The targets by URL watcher and object key.
    swos: Mutex<BTreeMap<String, Swos>>,
    swos_count: Arc<Counter>,
}

impl ApiWatcher {
    pub fn new(gw: Arc<GroupWatcher>, role: &str, swc_func: ScrapeWorkFunc) -> Arc<ApiWatcher> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Arc::new(ApiWatcher {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            role: role.to_owned(),
            swc_func,
            gw,
            swos: Mutex::new(BTreeMap::new()),
            swos_count: get_or_create_counter(&format!(
                "vm_promscrape_discovery_kubernetes_scrape_works{{role={role:?}}}"
            )),
        })
    }

    pub fn must_start(self: &Arc<Self>) {
        self.gw.inflight_start_calls.fetch_add(1, Ordering::SeqCst);
        self.gw.start_watchers_for_role(&self.role, Some(self));
        self.gw.inflight_start_calls.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn must_stop(&self) {
        self.gw.unsubscribe(self.id);
        let mut swos = self.swos.lock();
        let n: usize = swos.values().flat_map(BTreeMap::values).map(Vec::len).sum();
        self.swos_count.add_int64(-(n as i64));
        swos.clear();
    }

    fn scrape_works(&self, labelss: &[Labels]) -> Vec<Arc<ScrapeWork>> {
        labelss.iter().filter_map(|l| (self.swc_func)(l)).collect()
    }

    fn replace_scrape_works(&self, url: &str, by_key: Swos) {
        let count = |s: &Swos| s.values().map(Vec::len).sum::<usize>() as i64;
        let mut swos = self.swos.lock();
        self.swos_count.add_int64(count(&by_key) - swos.get(url).map_or(0, count));
        swos.insert(url.to_owned(), by_key);
    }

    /// Sets the targets of the object `key`; none removes it.
    fn set_scrape_works(&self, url: &str, key: &str, sws: Vec<Arc<ScrapeWork>>) {
        let mut swos = self.swos.lock();
        if !swos.contains_key(url) {
            swos.insert(url.to_owned(), Swos::new());
        }
        let Some(by_key) = swos.get_mut(url) else { return };
        let n = sws.len() as i64;
        let prev = if sws.is_empty() { by_key.remove(key) } else { by_key.insert(key.to_owned(), sws) };
        self.swos_count.add_int64(n - prev.map_or(0, |v| v.len() as i64));
    }

    pub fn get_scrape_work_objects(&self) -> Vec<Arc<ScrapeWork>> {
        self.gw.register_pending_api_watchers();
        let swos = self.swos.lock();
        swos.values().flat_map(BTreeMap::values).flatten().cloned().collect()
    }
}

/// What a URL watcher has seen and who wants it.
#[derive(Default)]
pub(crate) struct UrlState {
    pub role: String,
    pub objects_by_key: ObjectsByKey,
    pub(super) aws: BTreeMap<u64, Arc<ApiWatcher>>,
    pub(super) aws_pending: BTreeMap<u64, Arc<ApiWatcher>>,
    pub(super) need_recreate_scrape_works: bool,
}

fn subscribers(role: &str, status: &str) -> Arc<Counter> {
    get_or_create_counter(&format!("vm_promscrape_discovery_kubernetes_subscribers{{role={role:?},status={status:?}}}"))
}

/// The state of a group watcher, under its lock.
#[derive(Default)]
pub(crate) struct GroupState {
    pub attach_node_metadata: bool,
    pub attach_namespace_metadata: bool,
    /// The URL watchers by URL.
    pub m: BTreeMap<String, UrlState>,
}

impl GroupState {
    fn object(&self, role: &str, namespace: &str, name: &str) -> Option<&Object> {
        let namespace = if role == "node" || role == "namespace" { "" } else { namespace };
        let key = format!("{namespace}/{name}");
        self.m.values().filter(|u| u.role == role).find_map(|u| u.objects_by_key.get(&key))
    }

    pub fn pod(&self, namespace: &str, name: &str) -> Option<&Arc<Pod>> {
        match self.object("pod", namespace, name) {
            Some(Object::Pod(o)) => Some(o),
            _ => None,
        }
    }

    pub fn node(&self, name: &str) -> Option<&Node> {
        match self.object("node", "", name) {
            Some(Object::Node(o)) => Some(o),
            _ => None,
        }
    }

    pub fn service(&self, namespace: &str, name: &str) -> Option<&Service> {
        match self.object("service", namespace, name) {
            Some(Object::Service(o)) => Some(o),
            _ => None,
        }
    }

    pub fn namespace(&self, name: &str) -> Option<&Namespace> {
        match self.object("namespace", "", name) {
            Some(Object::Namespace(o)) => Some(o),
            _ => None,
        }
    }

    /// The targets of `objects` for each of `aws`, computed on all the CPUs.
    fn scrape_works_by_api_watcher(
        &self,
        objects: &[(&String, &Object)],
        aws: &[&Arc<ApiWatcher>],
        skip_empty: bool,
    ) -> Vec<Swos> {
        let work = |chunk: &[(&String, &Object)]| {
            let mut dst: Vec<Swos> = aws.iter().map(|_| Swos::new()).collect();
            for (key, o) in chunk {
                let labelss = o.get_target_labels(self);
                for (aw, by_key) in aws.iter().zip(&mut dst) {
                    let sws = aw.scrape_works(&labelss);
                    if !sws.is_empty() || !skip_empty {
                        by_key.insert((*key).clone(), sws);
                    }
                }
            }
            dst
        };
        let chunk = objects.len().div_ceil(vm_runtime::cgroup::available_cpus().max(1)).max(128);
        if objects.len() <= chunk {
            return work(objects);
        }
        let parts: Vec<Vec<Swos>> = std::thread::scope(|s| {
            let handles: Vec<_> = objects.chunks(chunk).map(|c| s.spawn(move || work(c))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
        });
        let mut dst: Vec<Swos> = aws.iter().map(|_| Swos::new()).collect();
        for part in parts {
            dst.iter_mut().zip(part).for_each(|(d, mut p)| d.append(&mut p));
        }
        dst
    }

    /// Rebuilds all the targets of the URL watcher `url` for its pending or its current
    /// subscribers.
    fn recreate_scrape_works(&self, url: &str, pending: bool) {
        let Some(u) = self.m.get(url) else { return };
        let aws: Vec<_> = if pending { u.aws_pending.values() } else { u.aws.values() }.collect();
        if aws.is_empty() {
            return;
        }
        let objects: Vec<_> = u.objects_by_key.iter().collect();
        let res = self.scrape_works_by_api_watcher(&objects, &aws, true);
        aws.iter().zip(res).for_each(|(aw, by_key)| aw.replace_scrape_works(url, by_key));
    }

    /// Updates the targets of the objects `keys` for all the subscribers.
    pub(super) fn update_scrape_works(&self, url: &str, keys: &[String]) {
        let Some(u) = self.m.get(url) else { return };
        let aws: Vec<_> = u.aws.values().collect();
        if aws.is_empty() {
            return;
        }
        let objects: Vec<_> = keys.iter().filter_map(|k| u.objects_by_key.get_key_value(k)).collect();
        let res = self.scrape_works_by_api_watcher(&objects, &aws, false);
        for (aw, by_key) in aws.iter().zip(res) {
            by_key.into_iter().for_each(|(key, sws)| aw.set_scrape_works(url, &key, sws));
        }
    }

    pub(super) fn remove_scrape_works(&self, url: &str, keys: &[String]) {
        let Some(u) = self.m.get(url) else { return };
        for key in keys {
            u.aws.values().for_each(|aw| aw.set_scrape_works(url, key, Vec::new()));
        }
    }

    fn register_pending_api_watchers(&mut self) {
        let urls: Vec<String> =
            self.m.iter().filter(|(_, u)| !u.aws_pending.is_empty()).map(|(k, _)| k.clone()).collect();
        for url in urls {
            self.recreate_scrape_works(&url, true);
            let Some(u) = self.m.get_mut(&url) else { continue };
            let n = u.aws_pending.len() as i64;
            u.aws.append(&mut u.aws_pending);
            subscribers(&u.role, "working").add_int64(n);
            subscribers(&u.role, "pending").add_int64(-n);
        }
    }

    /// Marks the URL watchers whose targets take labels from objects of `role`.
    pub(super) fn update_depended_scrape_works(&mut self, role: &str) {
        let (node, namespace) = (self.attach_node_metadata, self.attach_namespace_metadata);
        for u in self.m.values_mut() {
            let endpoints = matches!(u.role.as_str(), "endpoints" | "endpointslice");
            let depends = match role {
                "pod" => endpoints,
                "service" => endpoints,
                "node" => node && (u.role == "pod" || endpoints),
                "namespace" => namespace && (matches!(u.role.as_str(), "pod" | "service" | "ingress") || endpoints),
                _ => false,
            };
            u.need_recreate_scrape_works |= depends;
        }
    }
}

/// A thread of a URL watcher and what interrupts its requests.
type WatcherThread = (Arc<Mutex<Sockets>>, JoinHandle<()>);

/// The watchers of one API server with the same auth and filters.
pub(crate) struct GroupWatcher {
    pub api_server: String,
    namespaces: Vec<String>,
    selectors: Vec<Selector>,
    auth: Arc<AuthConfig>,
    proxy_url: Option<Url>,
    pub state: Mutex<GroupState>,
    pub(super) use_networking_v1beta1: AtomicBool,
    pub(super) use_discovery_v1beta1: AtomicBool,
    inflight_start_calls: AtomicI64,
    no_api_watchers: AtomicBool,
    pub(super) context: Context,
    /// The threads of the URL watchers with what interrupts their requests.
    threads: Mutex<Vec<WatcherThread>>,
}

/// The HTTP client of one URL watcher, whose requests [`Sockets::stop`] interrupts.
pub(crate) struct Transport {
    client: Http,
    pub(super) sockets: Arc<Mutex<Sockets>>,
}

type Groups = HashMap<String, Arc<GroupWatcher>>;

static GROUP_WATCHERS: LazyLock<Mutex<Groups>> = LazyLock::new(Mutex::default);

vm_runtime::inventory::submit! {
    vm_runtime::metrics::Init(|| {
        get_or_create_gauge("vm_promscrape_discovery_kubernetes_group_watchers", || GROUP_WATCHERS.lock().len() as f64);
    })
}

const CLEAN_INTERVAL: Duration = Duration::from_secs(7);

/// Drops the groups which stayed without subscribers for a whole interval. The delay lets
/// a config reload reuse the watchers of the previous config.
fn start_cleaner() {
    static CLEANER: Once = Once::new();
    CLEANER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(CLEAN_INTERVAL);
                clean_group_watchers();
            }
        });
    });
}

pub(super) fn clean_group_watchers() {
    let mut idle = Vec::new();
    GROUP_WATCHERS.lock().retain(|_, gw| {
        let Some(state) = gw.state.try_lock() else { return true };
        let subscribers: usize = state.m.values().map(|u| u.aws.len() + u.aws_pending.len()).sum();
        drop(state);
        if subscribers > 0 || gw.inflight_start_calls.load(Ordering::SeqCst) != 0 {
            gw.no_api_watchers.store(false, Ordering::SeqCst);
        } else if gw.no_api_watchers.swap(true, Ordering::SeqCst) {
            idle.push(Arc::clone(gw));
            return false;
        }
        true
    });
    idle.iter().for_each(|gw| gw.stop());
}

/// Stops all the watchers, for the shutdown.
pub(crate) fn stop_all() {
    let groups: Vec<_> = GROUP_WATCHERS.lock().drain().map(|(_, gw)| gw).collect();
    groups.iter().for_each(|gw| gw.stop());
}

fn selectors_key(selectors: &[Selector]) -> String {
    selectors.iter().map(|s| format!("{{role={:?}, label={:?}, field={:?}}}", s.role, s.label, s.field)).collect()
}

/// The group watcher for these settings, shared with the other SD configs which have them.
pub(crate) fn get_group_watcher(
    api_server: &str,
    auth: AuthConfig,
    namespaces: Vec<String>,
    selectors: Vec<Selector>,
    attach_node_metadata: bool,
    attach_namespace_metadata: bool,
    proxy_url: Option<Url>,
) -> Arc<GroupWatcher> {
    let key = format!(
        "apiServer={api_server}, namespaces={namespaces:?}, selectors={}, attachNodeMetadata={attach_node_metadata}, attachNamespaceMetadata={attach_namespace_metadata}, proxyURL={}, authConfig={auth}",
        selectors_key(&selectors),
        proxy_url.as_ref().map_or_else(|| "<nil>".to_owned(), ToString::to_string),
    );
    start_cleaner();
    let mut groups = GROUP_WATCHERS.lock();
    let gw = groups.entry(key).or_insert_with(|| {
        Arc::new(GroupWatcher {
            api_server: api_server.to_owned(),
            namespaces,
            selectors,
            auth: Arc::new(auth),
            proxy_url,
            state: Mutex::new(GroupState { attach_node_metadata, attach_namespace_metadata, m: BTreeMap::new() }),
            use_networking_v1beta1: AtomicBool::new(false),
            use_discovery_v1beta1: AtomicBool::new(false),
            inflight_start_calls: AtomicI64::new(0),
            no_api_watchers: AtomicBool::new(false),
            context: Context::new(),
            threads: Mutex::new(Vec::new()),
        })
    });
    // Reused before the cleaner saw it idle; under the lock, so that it cannot drop it now.
    gw.no_api_watchers.store(false, Ordering::SeqCst);
    Arc::clone(gw)
}

impl GroupWatcher {
    pub(super) fn new_transport(&self) -> Transport {
        let sockets = Arc::new(Mutex::new(Sockets::default()));
        let prefix = "vm_promscrape_discovery_kubernetes";
        let mut transport = new_transport(prefix);
        transport.dial = new_stat_dial_func(prefix, dial_func(None, Arc::clone(&sockets)));
        if let Some(url) = &self.proxy_url
            && !*USE_HTTP2_CLIENT.get()
        {
            transport.proxy = Proxy::Url(url.clone());
        }
        transport.max_idle_conns_per_host = 100;
        let transport: Arc<dyn RoundTripper> = self.auth.new_round_tripper(transport);
        let mut client = Http::new(transport);
        client.timeout = Some(*API_SERVER_TIMEOUT.get());
        Transport { client, sockets }
    }

    /// Starts the watchers of `role` and of the roles it takes labels from, subscribing `aw`
    /// to the former.
    pub(super) fn start_watchers_for_role(self: &Arc<Self>, role: &str, aw: Option<&Arc<ApiWatcher>>) {
        let (attach_node, attach_namespace) = {
            let state = self.state.lock();
            (state.attach_node_metadata, state.attach_namespace_metadata)
        };
        let endpoints = matches!(role, "endpoints" | "endpointslice");
        if endpoints {
            self.start_watchers_for_role("pod", None);
            self.start_watchers_for_role("service", None);
        }
        if attach_node && (role == "pod" || endpoints) {
            self.start_watchers_for_role("node", None);
        }
        if attach_namespace && (matches!(role, "pod" | "service" | "ingress") || endpoints) {
            self.start_watchers_for_role("namespace", None);
        }
        for path in get_api_paths_with_namespaces(role, &self.namespaces, &self.selectors) {
            let url = format!("{}{path}", self.api_server);
            let need_start = {
                let mut state = self.state.lock();
                let need_start = !state.m.contains_key(&url);
                let u = state
                    .m
                    .entry(url.clone())
                    .or_insert_with(|| UrlState { role: role.to_owned(), ..UrlState::default() });
                if let Some(aw) = aw
                    && !u.aws.contains_key(&aw.id)
                    && u.aws_pending.insert(aw.id, Arc::clone(aw)).is_none()
                {
                    subscribers(role, "pending").inc();
                }
                need_start
            };
            if !need_start {
                continue;
            }
            let recreate = endpoints
                || (attach_node && role == "pod")
                || (attach_namespace && matches!(role, "pod" | "service" | "ingress"));
            self.start_url_watcher(role, url, recreate);
        }
    }

    fn start_url_watcher(self: &Arc<Self>, role: &str, url: String, recreate: bool) {
        get_or_create_counter(&format!("vm_promscrape_discovery_kubernetes_url_watchers{{role={role:?}}}")).inc();
        infof!("started {} watcher for {:?}", role, redact_url(&url));
        let transport = self.new_transport();
        let sockets = Arc::clone(&transport.sockets);
        let mut watcher = super::url_watcher::UrlWatcher::new(Arc::clone(self), role, url, transport);
        // The initial list is loaded before returning.
        watcher.reload_objects();
        let mut threads = self.threads.lock();
        if self.context.is_canceled() {
            return;
        }
        if recreate {
            let (gw, url) = (Arc::clone(self), watcher.url.clone());
            threads.push((Arc::clone(&sockets), std::thread::spawn(move || gw.recreate_loop(&url))));
        }
        threads.push((sockets, std::thread::spawn(move || watcher.watch_for_updates())));
    }

    /// Rebuilds the targets of `url` after the objects they take labels from have changed.
    fn recreate_loop(&self, url: &str) {
        let min_sleep = vm_util::timeutil::add_jitter_to_duration(Duration::from_secs(5));
        let mut sleep = min_sleep;
        while self.context.sleep(sleep) {
            let start = vm_runtime::clock::monotonic_nanos();
            let mut state = self.state.lock();
            let Some(u) = state.m.get_mut(url) else { continue };
            if std::mem::take(&mut u.need_recreate_scrape_works) {
                state.recreate_scrape_works(url, false);
                let took = vm_runtime::clock::monotonic_nanos() - start;
                sleep = Duration::from_nanos(u64::try_from(took).unwrap_or(0)).max(min_sleep);
            }
        }
    }

    /// Cancels the requests in progress and waits for the watchers to exit.
    pub(super) fn stop(&self) {
        self.context.cancel();
        let threads = std::mem::take(&mut *self.threads.lock());
        threads.iter().for_each(|(sockets, _)| Sockets::stop(sockets));
        threads.into_iter().for_each(|(_, t)| {
            let _ = t.join();
        });
    }

    pub(super) fn do_request(&self, transport: &Transport, url: &str) -> anyhow::Result<Response> {
        let mut url = url.to_owned();
        let groups = [
            ("/apis/networking.k8s.io/v1", &self.use_networking_v1beta1),
            ("/apis/discovery.k8s.io/v1", &self.use_discovery_v1beta1),
        ];
        for (prefix, beta) in groups {
            if beta.load(Ordering::SeqCst) {
                url = url.replacen(&format!("{prefix}/"), &format!("{prefix}beta1/"), 1);
            }
        }
        loop {
            anyhow::ensure!(!self.context.is_canceled(), "context canceled");
            let mut req = Request::get(&url)?;
            let hide = |e: anyhow::Error| anyhow::anyhow!("{}", redact_text(&format!("{e:#}")));
            self.auth.set_headers(&mut req, true).map_err(|e| hide(e.context("cannot set request headers")))?;
            let resp = transport.client.send(req).map_err(hide)?;
            let fallback = groups
                .iter()
                .find(|(prefix, beta)| url.contains(&format!("{prefix}/")) && !beta.load(Ordering::SeqCst));
            match fallback {
                Some((prefix, beta)) if resp.status == 404 => {
                    beta.store(true, Ordering::SeqCst);
                    url = url.replacen(&format!("{prefix}/"), &format!("{prefix}beta1/"), 1);
                }
                _ => return Ok(resp),
            }
        }
    }

    fn register_pending_api_watchers(&self) {
        self.state.lock().register_pending_api_watchers();
    }

    fn unsubscribe(&self, id: u64) {
        for u in self.state.lock().m.values_mut() {
            if u.aws_pending.remove(&id).is_some() {
                subscribers(&u.role, "pending").dec();
            }
            if u.aws.remove(&id).is_some() {
                subscribers(&u.role, "working").dec();
            }
        }
    }
}

fn object_type_by_role(role: &str) -> &'static str {
    match role {
        "node" => "nodes",
        "pod" => "pods",
        "service" => "services",
        "endpoints" => "endpoints",
        "endpointslice" => "endpointslices",
        "ingress" => "ingresses",
        "namespace" => "namespaces",
        _ => vm_runtime::panicf!("BUG: unknown role={:?}", role),
    }
}

fn get_api_path(object_type: &str, namespace: &str, query: &str) -> String {
    let mut suffix = object_type.to_owned();
    if !namespace.is_empty() {
        suffix = format!("namespaces/{namespace}/{object_type}");
    }
    if !query.is_empty() {
        suffix = format!("{suffix}?{query}");
    }
    match object_type {
        "ingresses" => format!("/apis/networking.k8s.io/v1/{suffix}"),
        "endpointslices" => format!("/apis/discovery.k8s.io/v1/{suffix}"),
        _ => format!("/api/v1/{suffix}"),
    }
}

fn join_selectors(role: &str, selectors: &[Selector]) -> String {
    let mut args = Vec::new();
    for (arg, value) in [("labelSelector", false), ("fieldSelector", true)] {
        let values: Vec<&str> = selectors
            .iter()
            .filter(|s| s.role == role)
            .map(|s| if value { s.field.as_str() } else { s.label.as_str() })
            .filter(|s| !s.is_empty())
            .collect();
        if !values.is_empty() {
            args.push(format!("{arg}={}", query_escape(&values.join(","))));
        }
    }
    args.join("&")
}

/// The paths of the lists to watch for `role`.
pub(super) fn get_api_paths_with_namespaces(role: &str, namespaces: &[String], selectors: &[Selector]) -> Vec<String> {
    let object_type = object_type_by_role(role);
    let query = join_selectors(role, selectors);
    if matches!(object_type, "nodes" | "namespaces") || namespaces.is_empty() {
        return vec![get_api_path(object_type, "", &query)];
    }
    namespaces.iter().map(|ns| get_api_path(object_type, ns, &query)).collect()
}
