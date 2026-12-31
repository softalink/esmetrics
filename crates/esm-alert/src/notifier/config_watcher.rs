//! Notifiers from a config, discovered and reloaded at runtime.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use esm_http::promauth::HttpClientConfig;
use esm_promscrape::discovery;
use esm_protocol::promrelabel::{ParsedConfigs, labels_to_string};
use esm_protocol::promutil::Labels;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{errorf, redact};
use parking_lot::{Mutex, RwLock};

use super::config::{Config, SdEntry, parse_config, parse_labels, redact_labels};
use super::flags::SUPPRESS_DUPLICATE_TARGET_ERRORS;
use super::{AlertManager, AlertUrlGenerator, Notifiers, Target, TargetType};

type Targets = BTreeMap<TargetType, Vec<Target>>;

/// Keeps the notifiers of the last config which was applied successfully.
pub(super) struct ConfigWatcher {
    is_reloading: AtomicBool,
    watcher: RwLock<Arc<TargetsWatcher>>,
}

/// Discovers the notifiers of a single config.
struct TargetsWatcher {
    config: Config,
    generator: AlertUrlGenerator,
    targets: Arc<RwLock<Targets>>,
    /// Closed to stop the threads.
    stop: Mutex<Option<Sender<()>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl ConfigWatcher {
    pub fn new(config: Config, generator: AlertUrlGenerator) -> Result<ConfigWatcher> {
        let watcher = RwLock::new(TargetsWatcher::start(config, generator)?);
        Ok(ConfigWatcher { is_reloading: AtomicBool::new(false), watcher })
    }

    fn current(&self) -> Arc<TargetsWatcher> {
        Arc::clone(&self.watcher.read())
    }

    /// The notifiers sorted by address.
    pub fn notifiers(&self) -> Notifiers {
        let targets = self.targets();
        let mut notifiers: Notifiers = targets.into_values().flatten().map(|t| t.notifier).collect();
        notifiers.sort_by_cached_key(|n| n.addr());
        notifiers
    }

    pub fn targets(&self) -> Targets {
        self.current().targets.read().clone()
    }

    pub fn alert_relabel_configs(&self) -> Option<Arc<ParsedConfigs>> {
        self.current().config.alert_relabel_configs.clone()
    }

    /// Applies the config at `path` if it differs. Does nothing during another reload.
    pub fn reload(&self, path: &str) -> Result<()> {
        if self.is_reloading.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let result = self.apply(path);
        self.is_reloading.store(false, Ordering::Release);
        result
    }

    fn apply(&self, path: &str) -> Result<()> {
        let config = parse_config(path)?;
        let old = self.current();
        if config.checksum == old.config.checksum {
            return Ok(());
        }
        // The new notifiers start before the old ones stop, which keep working if this fails.
        let new = TargetsWatcher::start(config, Arc::clone(&old.generator))?;
        *self.watcher.write() = new;
        old.must_stop();
        Ok(())
    }

    #[cfg(test)]
    pub fn must_stop(&self) {
        self.current().must_stop();
    }
}

impl TargetsWatcher {
    fn start(config: Config, generator: AlertUrlGenerator) -> Result<Arc<TargetsWatcher>> {
        let (stop, stopped) = bounded(0);
        let watcher = TargetsWatcher {
            config,
            generator,
            targets: Arc::default(),
            stop: Mutex::new(Some(stop)),
            threads: Mutex::default(),
        };
        if let Err(e) = watcher.start_discovery(&stopped) {
            watcher.must_stop();
            return Err(e);
        }
        Ok(Arc::new(watcher))
    }

    fn start_discovery(&self, stopped: &Receiver<()>) -> Result<()> {
        self.add_static_targets()?;
        self.add(TargetType::Consul, "consul_sd_configs", &self.config.consul_sd_configs, stopped)
            .context("failed to start consulSD discovery")?;
        self.add(TargetType::Dns, "dns_sd_configs", &self.config.dns_sd_configs, stopped)
            .context("failed to start DNSSD discovery")
    }

    fn add_static_targets(&self) -> Result<()> {
        for sc in &self.config.static_configs {
            let http = merge_http_client_configs(&self.config.http, &sc.http);
            for target in &sc.targets {
                let shown = redact::url(target);
                let parsed = parse_labels(target, &Labels::default(), &self.config)
                    .with_context(|| format!("failed to parse labels for target {}", Quoted(&shown)))?;
                // Go starts a notifier without an address for a dropped target.
                let Some((url, labels)) = parsed else { continue };
                let relabeling = Some(Arc::clone(&sc.alert_relabel_configs));
                let target = new_target(url, labels, &http, relabeling, &self.config, &self.generator)
                    .with_context(|| format!("failed to init alertmanager for addr {}", Quoted(&shown)))?;
                self.targets.write().entry(TargetType::Static).or_default().push(target);
            }
        }
        Ok(())
    }

    /// Discovers the targets of the entries now and then periodically.
    fn add(&self, kind: TargetType, key: &str, entries: &[SdEntry], stopped: &Receiver<()>) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let interval = discovery::check_interval(key).unwrap_or(Duration::from_secs(30));
        let discovery = Discovery {
            kind,
            entries: entries.to_vec(),
            // The other fields serve for making notifiers.
            config: self.config.clone(),
            generator: Arc::clone(&self.generator),
            targets: Arc::clone(&self.targets),
        };
        let (metadata, errors) = discovery.target_metadata();
        if let Some(e) = errors.into_iter().next() {
            return Err(e.context(format!("failed to init notifier for \"{kind}\"")));
        }
        discovery.update_targets(metadata);
        let stopped = stopped.clone();
        self.threads.lock().push(std::thread::spawn(move || {
            while stopped.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
                let (metadata, errors) = discovery.target_metadata();
                for e in errors {
                    errorf!("failed to init notifier for \"{}\": {:#}", kind, e);
                }
                discovery.update_targets(metadata);
            }
        }));
        Ok(())
    }

    fn must_stop(&self) {
        self.stop.lock().take();
        for thread in self.threads.lock().drain(..) {
            let _ = thread.join();
        }
        let targets = std::mem::take(&mut *self.targets.write());
        targets.values().flatten().for_each(|t| t.notifier.close());
        self.config.consul_sd_configs.iter().for_each(|c| c.config.must_stop());
    }
}

/// The discovery of the targets of one kind.
struct Discovery {
    kind: TargetType,
    entries: Vec<SdEntry>,
    config: Config,
    generator: AlertUrlGenerator,
    targets: Arc<RwLock<Targets>>,
}

struct TargetMetadata {
    labels: Labels<'static>,
    alert_relabel_configs: Arc<ParsedConfigs>,
}

impl Discovery {
    /// The discovered targets by URL.
    fn target_metadata(&self) -> (BTreeMap<String, TargetMetadata>, Vec<anyhow::Error>) {
        let mut found = BTreeMap::new();
        let mut errors = Vec::new();
        let mut discovered = Vec::new();
        for entry in &self.entries {
            match entry.config.get_labels(&self.config.base_dir) {
                Ok(labels) => discovered.extend(labels.into_iter().map(|l| (entry, l))),
                Err(e) => return (found, vec![e.context("failed to get labels: got labels err")]),
            }
        }
        for (entry, labels) in discovered {
            let target = String::from_utf8_lossy(labels.get("__address__")).into_owned();
            let (url, processed) = match parse_labels(&target, &labels, &self.config) {
                Ok(Some(parsed)) => parsed,
                Ok(None) => continue,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            // Targets which only differ in their alert_relabel_configs are duplicates too: it's mostly
            // a misconfiguration, which could duplicate notifications.
            if found.contains_key(&url) {
                if !SUPPRESS_DUPLICATE_TARGET_ERRORS.get() {
                    errorf!(
                        "skipping duplicate target with identical address {}; make sure service discovery and relabeling is set up properly; original labels: {}; resulting labels: {}",
                        Quoted(&redact::url(&url)),
                        labels_to_string(&redact_labels(&labels).labels),
                        labels_to_string(&redact_labels(&processed).labels)
                    );
                }
                continue;
            }
            let alert_relabel_configs = Arc::clone(&entry.alert_relabel_configs);
            found.insert(url, TargetMetadata { labels: processed, alert_relabel_configs });
        }
        (found, errors)
    }

    /// Closes the notifiers of the gone targets and creates those of the new ones.
    fn update_targets(&self, mut found: BTreeMap<String, TargetMetadata>) {
        let mut all = self.targets.write();
        let targets = all.entry(self.kind).or_default();
        targets.retain(|t| {
            let is_found = found.remove(&t.url).is_some();
            if !is_found {
                t.notifier.close();
            }
            is_found
        });
        for (url, metadata) in found {
            let shown = redact::url(&url).into_owned();
            let relabeling = Some(metadata.alert_relabel_configs);
            match new_target(url, metadata.labels, &self.config.http, relabeling, &self.config, &self.generator) {
                Ok(target) => targets.push(target),
                Err(e) => errorf!("failed to init {} notifier with addr {}: {:#}", self.kind, Quoted(&shown), e),
            }
        }
    }
}

fn new_target(
    url: String,
    labels: Labels<'static>,
    http: &HttpClientConfig,
    alert_relabel_configs: Option<Arc<ParsedConfigs>>,
    config: &Config,
    generator: &AlertUrlGenerator,
) -> Result<Target> {
    let alert_relabel_configs = alert_relabel_configs.filter(|c| !c.is_empty());
    let notifier = AlertManager::new(&url, Arc::clone(generator), http, alert_relabel_configs, config.timeout)?;
    Ok(Target { notifier: Arc::new(notifier), url, labels: redact_labels(&labels) })
}

/// `child` with its missing fields taken from `parent`.
pub(super) fn merge_http_client_configs(parent: &HttpClientConfig, child: &HttpClientConfig) -> HttpClientConfig {
    let (parent, child) = (parent.clone(), child.clone());
    let or = |a: String, b: String| if a.is_empty() { b } else { a };
    HttpClientConfig {
        authorization: child.authorization.or(parent.authorization),
        basic_auth: child.basic_auth.or(parent.basic_auth),
        bearer_token: child.bearer_token.or(parent.bearer_token),
        bearer_token_file: or(child.bearer_token_file, parent.bearer_token_file),
        oauth2: child.oauth2.or(parent.oauth2),
        tls_config: child.tls_config.or(parent.tls_config),
        headers: if child.headers.is_empty() { parent.headers } else { child.headers },
        follow_redirects: child.follow_redirects,
    }
}
