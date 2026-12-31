//! Keeps the scraped targets in line with the config and the service discovery.
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, never, select, tick};
use esm_runtime::metrics::{Counter, Gauge, Histogram, Set, register_set};
use esm_runtime::metrics::{get_or_create_counter, get_or_create_gauge, get_or_create_histogram};
use esm_runtime::{cgroup, clock, errorf, fatalf, infof, procutil};
use esm_util::fasttime;
use parking_lot::{Mutex, RwLock};

use crate::client::Client;
use crate::cluster;
use crate::config::{Config, load_config};
use crate::discovery::{self, SD_KEYS};
use crate::flags::{
    CONFIG_CHECK_INTERVAL, FILE_SD_CHECK_INTERVAL, PROMSCRAPE_CONFIG_FILE, SUPPRESS_DUPLICATE_SCRAPE_TARGET_ERRORS,
};
use crate::redact::redact_url;
use crate::scheduler::{self, Task};
use crate::scrapework::{PushDataFn, ScrapeWork, ScrapeWorker};
use crate::targetstatus::{DropReason, dropped_targets, tsm_global};

struct Global {
    stop: Sender<()>,
    thread: JoinHandle<()>,
    stopping: Arc<AtomicBool>,
}

static GLOBAL: Mutex<Option<Global>> = Mutex::new(None);
static PENDING_SCRAPE_CONFIGS: AtomicI32 = AtomicI32::new(0);
/// The `-promscrape.config` contents, with secrets masked.
static CONFIG_DATA: RwLock<Option<String>> = RwLock::new(None);

/// The number of discovery mechanisms which haven't finished their first round.
pub fn pending_scrape_configs() -> i32 {
    PENDING_SCRAPE_CONFIGS.load(Ordering::SeqCst)
}

/// Writes the `-promscrape.config` contents, with secrets masked.
pub fn write_config_data(w: &mut impl Write) -> std::io::Result<()> {
    match CONFIG_DATA.read().as_ref() {
        Some(data) => w.write_all(data.as_bytes()),
        None => Ok(()),
    }
}

/// Starts scraping the targets of `-promscrape.config`, passing the data to `push_data`.
pub fn init(push_data: PushDataFn) {
    cluster::must_init_cluster_member_id();
    cluster::init_cluster_shard_by_labels();
    discovery::kubernetes::warn_unsupported_flags();
    let (stop, stopped) = bounded(0);
    let stopping = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopping);
    let builder = thread::Builder::new().name("promscrape".into());
    let thread = builder.spawn(move || run_scraper(PROMSCRAPE_CONFIG_FILE.get(), push_data, &stopped, &flag));
    match thread {
        Ok(thread) => *GLOBAL.lock() = Some(Global { stop, thread, stopping }),
        Err(e) => fatalf!("cannot start the scraper thread: {}", e),
    }
}

/// Stops scraping. Stale markers aren't sent, like in Prometheus.
pub fn stop() {
    let Some(global) = GLOBAL.lock().take() else { return };
    global.stopping.store(true, Ordering::SeqCst);
    drop(global.stop);
    if global.thread.join().is_err() {
        errorf!("the scraper thread panicked");
    }
    // The watchers are process-wide: a test which stops the scraper must not stop those of
    // the tests running beside it.
    if !cfg!(test) {
        discovery::stop_all();
    }
}

struct ConfigMetrics {
    reloads: Arc<Counter>,
    reload_errors: Arc<Counter>,
    success: Arc<Gauge>,
    timestamp: Arc<Counter>,
}

impl ConfigMetrics {
    fn register() -> ConfigMetrics {
        let set = Arc::new(Set::new());
        let m = ConfigMetrics {
            reloads: set.new_counter("vm_promscrape_config_reloads_total"),
            reload_errors: set.new_counter("vm_promscrape_config_reloads_errors_total"),
            success: set.new_settable_gauge("vm_promscrape_config_last_reload_successful"),
            timestamp: set.new_counter("vm_promscrape_config_last_reload_success_timestamp_seconds"),
        };
        register_set(&set);
        m
    }

    fn loaded(&self) {
        self.success.set(1.0);
        self.timestamp.set(fasttime::unix_timestamp());
    }
}

fn run_scraper(config_file: &str, push_data: PushDataFn, global_stop: &Receiver<()>, stopping: &Arc<AtomicBool>) {
    if config_file.is_empty() {
        return;
    }
    let metrics = ConfigMetrics::register();
    // Before the config is read, so that no later signal is lost.
    let sighup = procutil::new_sighup_chan();
    let shown = redact_url(config_file);
    infof!("reading scrape configs from {:?}", shown);
    let mut cfg = match load_config(config_file) {
        Ok(cfg) => Arc::new(cfg),
        Err(e) => fatalf!("cannot read {:?}: {:#}", shown, e),
    };
    *CONFIG_DATA.write() = Some(cfg.marshal());
    cfg.must_start();
    metrics.loaded();

    let mut scs = ScrapeConfigs::start(&push_data, stopping);
    let ticker = match *CONFIG_CHECK_INTERVAL.get() {
        d if d.is_zero() => never(),
        d => tick(d),
    };
    scs.update_config(&cfg);
    loop {
        let on_sighup = select! {
            recv(sighup) -> _ => true,
            recv(ticker) -> _ => false,
            recv(global_stop) -> _ => break,
        };
        if on_sighup {
            infof!("SIGHUP received; reloading Prometheus configs from {:?}", shown);
        }
        let mut new = match load_config(config_file) {
            Ok(new) => new,
            Err(e) => {
                metrics.reload_errors.inc();
                metrics.success.set(0.0);
                let when = if on_sighup { " on SIGHUP" } else { "" };
                errorf!("cannot read {:?}{}: {:#}; continuing with the previous config", shown, when, e);
                continue;
            }
        };
        metrics.success.set(1.0);
        if !new.must_restart(&cfg) {
            if on_sighup {
                infof!("nothing changed in {:?}", shown);
            }
            continue;
        }
        cfg = Arc::new(new);
        *CONFIG_DATA.write() = Some(cfg.marshal());
        metrics.reloads.inc();
        metrics.timestamp.set(fasttime::unix_timestamp());
        scs.update_config(&cfg);
    }
    cfg.must_stop();
    infof!("stopping Prometheus scrapers");
    let start = clock::monotonic_nanos();
    scs.stop();
    infof!("stopped Prometheus scrapers in {:.3} seconds", (clock::monotonic_nanos() - start) as f64 / 1e9);
}

/// Which targets a scraper group handles.
#[derive(Clone, Copy)]
enum Source {
    Sd(usize),
    FileSd,
    Static,
}

impl Source {
    fn get_scrape_work(self, cfg: &Config, prev: &[Arc<ScrapeWork>]) -> Vec<Arc<ScrapeWork>> {
        match self {
            Source::Sd(kind) => cfg.get_sd_scrape_work(kind, prev),
            Source::FileSd => cfg.get_file_sd_scrape_work(prev),
            Source::Static => cfg.get_static_scrape_work(),
        }
    }
}

/// One thread per discovery mechanism.
struct ScrapeConfigs {
    stop: Sender<()>,
    updates: Vec<Sender<Arc<Config>>>,
    threads: Vec<JoinHandle<()>>,
}

impl ScrapeConfigs {
    fn start(push_data: &PushDataFn, stopping: &Arc<AtomicBool>) -> ScrapeConfigs {
        let (stop, stopped) = bounded(0);
        let mut scs = ScrapeConfigs { stop, updates: Vec::new(), threads: Vec::new() };
        for (kind, key) in SD_KEYS.iter().enumerate() {
            let interval = discovery::provider(key).map_or(Duration::ZERO, |p| (p.check_interval)());
            scs.add(key, interval, Source::Sd(kind), push_data, &stopped, stopping);
        }
        let interval = *FILE_SD_CHECK_INTERVAL.get();
        scs.add("file_sd_configs", interval, Source::FileSd, push_data, &stopped, stopping);
        scs.add("static_configs", Duration::ZERO, Source::Static, push_data, &stopped, stopping);
        scs
    }

    fn add(
        &mut self,
        name: &'static str,
        interval: Duration,
        source: Source,
        push_data: &PushDataFn,
        stopped: &Receiver<()>,
        stopping: &Arc<AtomicBool>,
    ) {
        PENDING_SCRAPE_CONFIGS.fetch_add(1, Ordering::SeqCst);
        let (updates, configs) = bounded::<Arc<Config>>(1);
        let group = ScraperGroup::new(name, Arc::clone(push_data), Arc::clone(stopping));
        let stopped = stopped.clone();
        let duration =
            get_or_create_histogram(&format!("vm_promscrape_service_discovery_duration_seconds{{type={name:?}}}"));
        let builder = thread::Builder::new().name(name.into());
        match builder.spawn(move || run_scrape_config(&group, source, interval, &configs, &stopped, &duration)) {
            Ok(thread) => self.threads.push(thread),
            Err(e) => fatalf!("cannot start the thread of {}: {}", name, e),
        }
        self.updates.push(updates);
    }

    fn update_config(&mut self, cfg: &Arc<Config>) {
        for updates in &self.updates {
            // Fails only if the receiving thread panicked.
            let _ = updates.send(Arc::clone(cfg));
        }
    }

    fn stop(self) {
        drop(self.stop);
        for thread in self.threads {
            if thread.join().is_err() {
                errorf!("a service discovery thread panicked");
            }
        }
    }
}

fn run_scrape_config(
    group: &ScraperGroup,
    source: Source,
    interval: Duration,
    configs: &Receiver<Arc<Config>>,
    stopped: &Receiver<()>,
    duration: &Histogram,
) {
    let ticker = if interval.is_zero() { never() } else { tick(interval) };
    let Ok(mut cfg) = configs.recv() else { return };
    let mut prev = Vec::new();
    let mut update = |cfg: &Config| {
        let start = clock::now_nanos();
        let sws = source.get_scrape_work(cfg, &prev);
        group.update(&sws);
        prev = sws;
        // A mechanism without any target is considered inactive.
        if group.scrapers_started.get() > 0 {
            duration.update_duration(start);
        }
    };
    update(&cfg);
    PENDING_SCRAPE_CONFIGS.fetch_sub(1, Ordering::SeqCst);
    loop {
        select! {
            recv(stopped) -> _ => break,
            recv(configs) -> new => match new {
                Ok(new) => cfg = new,
                Err(_) => break,
            },
            recv(ticker) -> _ => {}
        }
        update(&cfg);
    }
    group.stop();
}

/// The running scrapers of one discovery mechanism, by [`ScrapeWork::key`].
pub(crate) struct ScraperGroup {
    name: String,
    scrapers: Mutex<HashMap<String, Arc<Task>>>,
    push_data: PushDataFn,
    pub changes_count: Arc<Counter>,
    active_scrapers: Arc<Counter>,
    pub scrapers_started: Arc<Counter>,
    scrapers_stopped: Arc<Counter>,
    /// Set on shutdown.
    stopping: Arc<AtomicBool>,
}

/// Stops the tasks on all the CPUs, as sending the stale markers takes CPU.
fn stop_tasks(tasks: &[Arc<Task>], send_markers: bool) {
    let chunk = tasks.len().div_ceil(cgroup::available_cpus().max(1)).max(1);
    thread::scope(|s| {
        for tasks in tasks.chunks(chunk) {
            s.spawn(move || tasks.iter().for_each(|t| t.stop(send_markers)));
        }
    });
}

impl ScraperGroup {
    pub(crate) fn new(name: &str, push_data: PushDataFn, stopping: Arc<AtomicBool>) -> ScraperGroup {
        let counter = |metric: &str| get_or_create_counter(&format!("vm_promscrape_{metric}{{type={name:?}}}"));
        for (status, up) in [("up", true), ("down", false)] {
            let group = name.to_owned();
            get_or_create_gauge(&format!("vm_promscrape_targets{{type={name:?}, status={status:?}}}"), move || {
                tsm_global().status_by_group(&group, up) as f64
            });
        }
        ScraperGroup {
            name: name.to_owned(),
            scrapers: Mutex::default(),
            push_data,
            changes_count: counter("config_changes_total"),
            active_scrapers: counter("active_scrapers"),
            scrapers_started: counter("scrapers_started_total"),
            scrapers_stopped: counter("scrapers_stopped_total"),
            stopping,
        }
    }

    pub(crate) fn stop(&self) {
        let tasks: Vec<_> = self.scrapers.lock().drain().map(|(_, t)| t).collect();
        stop_tasks(&tasks, !self.stopping.load(Ordering::SeqCst));
    }

    /// Stops the scrapers of the disappeared targets and starts those of the new ones.
    pub(crate) fn update(&self, sws: &[Arc<ScrapeWork>]) {
        let mut scrapers = self.scrapers.lock();
        let mut keys: HashMap<String, &ScrapeWork> = HashMap::with_capacity(sws.len());
        let mut to_start = Vec::new();
        for sw in sws {
            let key = sw.key();
            if let Some(first) = keys.get(&key) {
                if !*SUPPRESS_DUPLICATE_SCRAPE_TARGET_ERRORS.get() {
                    let original =
                        |sw: &ScrapeWork| sw.original_labels.as_ref().map_or_else(String::new, |l| l.labels_string());
                    errorf!(
                        "skipping duplicate scrape target with identical labels; endpoint={}, labels={}; \
                         make sure service discovery and relabeling is set up properly; \
                         see also https://docs.victoriametrics.com/victoriametrics/vmagent/#troubleshooting; \
                         original labels for target1: {}; original labels for target2: {}",
                        sw.shown_url(),
                        sw.shown_labels(),
                        original(first),
                        original(sw)
                    );
                }
                dropped_targets().register(
                    sw.original_labels.clone(),
                    &sw.relabel_configs,
                    DropReason::Duplicate,
                    Vec::new(),
                );
                continue;
            }
            if !scrapers.contains_key(&key) {
                to_start.push((key.clone(), Arc::clone(sw)));
            }
            keys.insert(key, sw);
        }

        // The deleted scrapers stop before the new ones start, so that the series of a
        // replaced target don't overlap.
        let mut deleted = Vec::new();
        scrapers.retain(|key, task| {
            let keep = keys.contains_key(key);
            if !keep {
                deleted.push(Arc::clone(task));
            }
            keep
        });
        stop_tasks(&deleted, !self.stopping.load(Ordering::SeqCst));

        let mut added = 0;
        for (key, sw) in to_start {
            let client = match Client::new(Arc::clone(&sw)) {
                Ok(client) => client,
                Err(e) => {
                    errorf!("skipping scraper for url={}, job={} because of error: {:#}", sw.shown_url(), self.name, e);
                    continue;
                }
            };
            let worker = ScrapeWorker::new(sw, &self.name, client.into_read_data(), Arc::clone(&self.push_data));
            self.active_scrapers.inc();
            self.scrapers_started.inc();
            tsm_global().register(&worker);
            let (active, stopped) = (Arc::clone(&self.active_scrapers), Arc::clone(&self.scrapers_stopped));
            let on_stop = Box::new(move || {
                active.dec();
                stopped.inc();
            });
            scrapers.insert(key, scheduler::start(worker, on_stop));
            added += 1;
        }

        let removed = deleted.len();
        if added > 0 || removed > 0 {
            self.changes_count.add((added + removed) as u64);
            infof!(
                "{}: added targets: {}, removed targets: {}; total targets: {}",
                self.name,
                added,
                removed,
                scrapers.len()
            );
        }
    }
}
