//! The service watchers of Consul, Consul Agent and Nomad: one thread polls the service
//! names and one more per service polls its instances.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Result;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{errorf, infof};
use parking_lot::Mutex;

use crate::discoveryutil::{Client, Context};
use crate::redact::redact_url;

/// A watcher parses one response at a time.
const WATCHER_STACK_SIZE: usize = 512 << 10;

/// An API whose services are watched.
pub(crate) trait Source: Send + Sync + 'static {
    /// The instances of one service.
    type Instances: Clone + Default + Send + 'static;
    /// The name in the log messages.
    const NAME: &str;
    /// The package name in the metric names.
    const PACKAGE: &str;

    fn client(&self) -> &Client;

    /// How often the names and the instances are polled.
    fn interval(&self) -> Duration;

    /// The service names, or `None` if they haven't changed since `index`.
    fn service_names(&self, index: &mut i64) -> Result<Option<Vec<String>>>;

    /// The instances of `service`, or `None` if they haven't changed since `index`.
    fn instances(&self, ctx: &Context, service: &str, index: &mut i64) -> Result<Option<Self::Instances>>;
}

struct Service<I> {
    context: Context,
    instances: Arc<Mutex<I>>,
    thread: JoinHandle<()>,
}

struct State<I> {
    services: BTreeMap<String, Service<I>>,
    /// The threads of the removed services, which may still wait for a response.
    removed: Vec<JoinHandle<()>>,
    stopped: bool,
}

struct Metrics {
    created: Arc<Counter>,
    stopped: Arc<Counter>,
    count: Arc<Counter>,
}

impl Metrics {
    fn of(package: &str) -> Metrics {
        let counter =
            |name: &str| get_or_create_counter(&format!("vm_promscrape_discovery_{package}_service_watchers{name}"));
        Metrics { created: counter("_created_total"), stopped: counter("_stopped_total"), count: counter("") }
    }
}

// Go registers the counters when the packages are initialized.
esm_runtime::inventory::submit! {
    esm_runtime::metrics::Init(|| {
        for package in ["consul", "consulagent", "nomad"] {
            Metrics::of(package);
        }
    })
}

struct Shared<S: Source> {
    source: S,
    state: Mutex<State<S::Instances>>,
    metrics: LazyLock<Metrics, Box<dyn FnOnce() -> Metrics + Send>>,
}

pub(crate) struct Watcher<S: Source> {
    shared: Arc<Shared<S>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl<S: Source> Watcher<S> {
    /// Returns once the services and their instances are known.
    pub fn new(source: S) -> Watcher<S> {
        let metrics: Box<dyn FnOnce() -> Metrics + Send> = Box::new(|| Metrics::of(S::PACKAGE));
        let state = State { services: BTreeMap::new(), removed: Vec::new(), stopped: false };
        let shared = Arc::new(Shared { source, state: Mutex::new(state), metrics: LazyLock::new(metrics) });
        let api_server = redact_url(shared.source.client().api_server()).into_owned();
        infof!("started {} service watcher for {:?}", S::NAME, api_server);
        let mut index = 0;
        shared.update(&api_server, &mut index);
        let worker = Arc::clone(&shared);
        let thread = std::thread::spawn(move || {
            while worker.source.client().context().sleep(worker.source.interval()) {
                worker.update(&api_server, &mut index);
            }
        });
        Watcher { shared, thread: Mutex::new(Some(thread)) }
    }

    pub fn source(&self) -> &S {
        &self.shared.source
    }

    /// The instances by service name.
    pub fn snapshot(&self) -> BTreeMap<String, S::Instances> {
        let state = self.shared.state.lock();
        state.services.iter().map(|(name, s)| (name.clone(), s.instances.lock().clone())).collect()
    }

    /// Interrupts the requests and waits for the threads to exit.
    pub fn stop(&self) {
        self.shared.source.client().stop();
        let (services, removed) = {
            let mut state = self.shared.state.lock();
            state.stopped = true;
            (std::mem::take(&mut state.services), std::mem::take(&mut state.removed))
        };
        services.values().for_each(|s| s.context.cancel());
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
        for s in services.into_values() {
            let _ = s.thread.join();
            self.shared.metrics.stopped.inc();
        }
        removed.into_iter().for_each(|t| {
            let _ = t.join();
        });
    }
}

impl<S: Source> Shared<S> {
    fn update(self: &Arc<Self>, api_server: &str, index: &mut i64) {
        let mut new_index = *index;
        let names = match self.source.service_names(&mut new_index) {
            Ok(Some(names)) => names,
            Ok(None) => return,
            Err(e) => {
                if !self.source.client().context().is_canceled() {
                    errorf!("cannot obtain {} serviceNames from {:?}: {:#}", S::NAME, api_server, e);
                }
                return;
            }
        };
        self.update_services(api_server, &names.into_iter().collect());
        *index = new_index;
    }

    fn update_services(self: &Arc<Self>, api_server: &str, names: &BTreeSet<String>) {
        // Each new thread drops its sender after its first poll.
        let (polled, all_polled) = crossbeam_channel::bounded::<()>(0);
        {
            let mut state = self.state.lock();
            if state.stopped {
                return;
            }
            for name in names {
                if state.services.contains_key(name) {
                    continue;
                }
                let context = Context::new();
                let instances = Arc::new(Mutex::new(S::Instances::default()));
                let worker = Arc::clone(self);
                let (ctx, dst, polled) = (context.clone(), Arc::clone(&instances), polled.clone());
                let (service, api_server) = (name.clone(), api_server.to_owned());
                let builder = std::thread::Builder::new().name("service-watcher".into()).stack_size(WATCHER_STACK_SIZE);
                let spawned = builder.spawn(move || {
                    worker.metrics.count.inc();
                    worker.watch_service(&api_server, &service, &ctx, &dst, polled);
                    worker.metrics.count.dec();
                });
                match spawned {
                    Ok(thread) => {
                        self.metrics.created.inc();
                        state.services.insert(name.clone(), Service { context, instances, thread });
                    }
                    // The next change of the service names tries again.
                    Err(e) => errorf!("cannot start the {} watcher of serviceName={:?}: {}", S::NAME, name, e),
                }
            }
            let gone: Vec<String> = state.services.keys().filter(|n| !names.contains(*n)).cloned().collect();
            for name in gone {
                let Some(s) = state.services.remove(&name) else { continue };
                // Ends the long poll, so that churn doesn't pile up threads.
                self.source.client().cancel(&s.context);
                state.removed.push(s.thread);
                self.metrics.stopped.inc();
            }
            state.removed.retain(|t| !t.is_finished());
        }
        drop(polled);
        let _ = all_polled.recv();
    }

    fn watch_service(
        &self,
        api_server: &str,
        service: &str,
        ctx: &Context,
        dst: &Mutex<S::Instances>,
        polled: crossbeam_channel::Sender<()>,
    ) {
        let mut index = 0;
        let mut poll = || {
            let mut new_index = index;
            match self.source.instances(ctx, service, &mut new_index) {
                Ok(Some(v)) => {
                    *dst.lock() = v;
                    index = new_index;
                }
                Ok(None) => {}
                Err(e) => {
                    if !ctx.is_canceled() && !self.source.client().context().is_canceled() {
                        errorf!(
                            "cannot obtain {} serviceNodes for serviceName={:?} from {:?}: {:#}",
                            S::NAME,
                            service,
                            api_server,
                            e
                        );
                    }
                }
            }
        };
        poll();
        drop(polled);
        while ctx.sleep(self.source.interval()) {
            poll();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::TcpListener;

    use super::*;

    /// A source whose long polls are never answered.
    struct Hung(Client);

    impl Source for Hung {
        type Instances = ();
        const NAME: &str = "Hung";
        const PACKAGE: &str = "hung";

        fn client(&self) -> &Client {
            &self.0
        }

        fn interval(&self) -> Duration {
            Duration::from_secs(3600)
        }

        fn service_names(&self, _: &mut i64) -> Result<Option<Vec<String>>> {
            Ok(None)
        }

        fn instances(&self, ctx: &Context, service: &str, _: &mut i64) -> Result<Option<()>> {
            self.0.get_blocking_api_response_ctx(ctx, &format!("/{service}"), None)?;
            Ok(Some(()))
        }
    }

    #[test]
    fn a_removed_service_ends_its_long_poll() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (requested, request) = crossbeam_channel::bounded(1);
        let (closed, close) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0u8; 8192];
            let _ = c.read(&mut b);
            let _ = requested.send(());
            let _ = closed.send(c.read(&mut b).unwrap_or(0));
        });
        let client = Client::new(&url, None, None, None, &Default::default()).unwrap();
        let watcher = Watcher::new(Hung(client));
        let shared = Arc::clone(&watcher.shared);
        // Returns only after the first poll, so it runs aside.
        let add = std::thread::spawn(move || shared.update_services("x", &["s".to_owned()].into()));
        request.recv_timeout(Duration::from_secs(5)).expect("no long poll");
        watcher.shared.update_services("x", &BTreeSet::new());
        assert_eq!(close.recv_timeout(Duration::from_secs(5)), Ok(0), "the long poll goes on");
        add.join().unwrap();
        watcher.stop();
    }
}
