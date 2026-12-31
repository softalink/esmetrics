//! The targets of the config, per discovery mechanism.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc;

use anyhow::Result;
use esm_protocol::promutil::Labels;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::get_or_create_histogram;
use esm_runtime::{cgroup, errorf, fscore};

use super::{Config, FileSdConfig, ScrapeConfig, ScrapeWorkConfig, StaticConfig, load_static_configs};
use crate::discovery::SD_KEYS;
use crate::glob::glob;
use crate::redact::redact_url;
use crate::scrapework::ScrapeWork;

type Targets = Vec<Arc<ScrapeWork>>;
pub(crate) type LabelsGetter<'a> = dyn Fn(&str) -> Result<Vec<Labels<'static>>> + 'a;

fn by_job(prev: &[Arc<ScrapeWork>]) -> HashMap<&str, Targets> {
    let mut m: HashMap<&str, Targets> = HashMap::new();
    for sw in prev {
        m.entry(&sw.job_name_original).or_default().push(Arc::clone(sw));
    }
    m
}

/// Replaces the targets of a failed job, which start at `start`, with its previous ones.
fn restore_prev_targets(
    dst: &mut Targets,
    start: usize,
    job: &str,
    prev: &HashMap<&str, Targets>,
    discovery_type: &str,
) {
    dst.drain(start..);
    let Some(sws) = prev.get(job).filter(|v| !v.is_empty()) else { return };
    errorf!(
        "preserving the previous {} targets for job_name={} because of temporary discovery error",
        discovery_type,
        job
    );
    dst.extend(sws.iter().cloned());
}

/// Relabels the discovered targets on all the CPUs, keeping their order.
fn append_scrape_work_for_target_labels(
    dst: &mut Targets,
    swc: &ScrapeWorkConfig,
    target_labels: &[Labels<'static>],
    discovery_type: &str,
) {
    let start = esm_runtime::clock::now_nanos();
    let chunk = target_labels.len().div_ceil(cgroup::available_cpus().max(1)).max(256);
    let convert = |labels: &[Labels<'static>], out: &mpsc::Sender<(usize, Targets)>, index: usize| {
        let mut sws = Vec::with_capacity(labels.len());
        for meta_labels in labels {
            let target = String::from_utf8_lossy(meta_labels.get("__address__"));
            match swc.get_scrape_work(&target, None, Some(meta_labels)) {
                Ok(sw) => sws.extend(sw),
                Err(e) => errorf!(
                    "skipping {} target {} for job_name{} because of error: {:#}",
                    discovery_type,
                    Quoted(&redact_url(&target)),
                    swc.job_name,
                    e
                ),
            }
        }
        // The receiver outlives all the senders.
        let _ = out.send((index, sws));
    };
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|s| {
        let mut chunks = target_labels.chunks(chunk).enumerate();
        let first = chunks.next();
        for (i, labels) in chunks {
            let (tx, convert) = (tx.clone(), &convert);
            s.spawn(move || convert(labels, &tx, i));
        }
        if let Some((i, labels)) = first {
            convert(labels, &tx, i);
        }
    });
    drop(tx);
    let mut parts: Vec<(usize, Targets)> = rx.iter().collect();
    parts.sort_by_key(|(i, _)| *i);
    dst.extend(parts.into_iter().flat_map(|(_, sws)| sws));
    get_or_create_histogram(&format!("vm_promscrape_target_relabel_duration_seconds{{type={discovery_type:?}}}"))
        .update_duration(start);
}

impl FileSdConfig {
    fn append_scrape_work(&self, dst: &mut Targets, base_dir: &str, swc: &ScrapeWorkConfig) {
        for file in &self.files {
            let pattern = fscore::get_filepath(base_dir, file);
            let paths = if pattern.contains('*') {
                match glob(&pattern) {
                    Ok(paths) => paths,
                    Err(e) => {
                        // Other files may hold valid configs.
                        errorf!(
                            "skipping entry {} in `file_sd_config->files` for job_name={} because of error: {}",
                            Quoted(&redact_url(file)),
                            swc.job_name,
                            e
                        );
                        continue;
                    }
                }
            } else {
                vec![pattern]
            };
            for path in paths {
                let stcs = match load_static_configs(&path) {
                    Ok(stcs) => stcs,
                    Err(e) => {
                        errorf!(
                            "skipping file {} for job_name={} at `file_sd_configs` because of error: {:#}",
                            redact_url(&path),
                            swc.job_name,
                            e
                        );
                        continue;
                    }
                };
                let short = path
                    .strip_prefix(base_dir)
                    .map_or(path.as_str(), |p| p.strip_prefix(std::path::MAIN_SEPARATOR).unwrap_or(p));
                let meta_labels = Labels::from_map([("__meta_filepath", redact_url(short).as_ref())]);
                for stc in &stcs {
                    stc.append_scrape_work(dst, swc, Some(&meta_labels));
                }
            }
        }
    }
}

impl StaticConfig {
    fn append_scrape_work(&self, dst: &mut Targets, swc: &ScrapeWorkConfig, meta_labels: Option<&Labels>) {
        for target in &self.targets {
            // Other targets may be valid.
            if target.is_empty() {
                errorf!("skipping empty `static_configs` target for job_name={}", swc.job_name);
                continue;
            }
            match swc.get_scrape_work(target, self.labels.as_ref(), meta_labels) {
                Ok(sw) => dst.extend(sw),
                Err(e) => errorf!(
                    "skipping `static_configs` target {} for job_name={} because of error: {:#}",
                    Quoted(&redact_url(target)),
                    swc.job_name,
                    e
                ),
            }
        }
    }
}

impl Config {
    fn jobs(&self) -> impl Iterator<Item = (&ScrapeConfig, &ScrapeWorkConfig)> {
        self.scrape_configs.iter().filter_map(|sc| Some((sc.as_ref(), sc.swc.as_deref()?)))
    }

    /// The targets of `file_sd_configs`.
    pub(crate) fn get_file_sd_scrape_work(&self, prev: &[Arc<ScrapeWork>]) -> Targets {
        let mut dst = Vec::with_capacity(prev.len());
        for (sc, swc) in self.jobs() {
            for sdc in &sc.file_sd_configs {
                sdc.append_scrape_work(&mut dst, &self.base_dir, swc);
            }
        }
        dst
    }

    /// The targets of `static_configs`.
    pub(crate) fn get_static_scrape_work(&self) -> Targets {
        let mut dst = Vec::new();
        for (sc, swc) in self.jobs() {
            for stc in &sc.static_configs {
                stc.append_scrape_work(&mut dst, swc, None);
            }
        }
        dst
    }

    /// The targets of the `*_sd_configs` list `SD_KEYS[kind]`.
    pub(crate) fn get_sd_scrape_work(&self, kind: usize, prev: &[Arc<ScrapeWork>]) -> Targets {
        let key = SD_KEYS[kind];
        // The name in the log messages lacks the final `s` of the config key.
        let discovery_type = &key[..key.len() - 1];
        if key == "kubernetes_sd_configs" {
            return self.get_scrape_work_objects(kind, discovery_type, prev);
        }
        self.get_scrape_work_generic(
            |sc, visitor| {
                for sdc in sc.sd_configs.get(&kind).into_iter().flatten() {
                    visitor(&|dir: &str| sdc.get_labels(dir));
                }
            },
            discovery_type,
            prev,
        )
    }

    fn get_scrape_work_objects(&self, kind: usize, discovery_type: &str, prev: &[Arc<ScrapeWork>]) -> Targets {
        let prev_by_job = by_job(prev);
        let mut dst = Vec::with_capacity(prev.len());
        for (sc, swc) in self.jobs() {
            let start = dst.len();
            let res = sc.sd_configs.get(&kind).into_iter().flatten().try_for_each(|sdc| {
                match sdc.get_scrape_work_objects() {
                    Some(sws) => dst.extend(sws?),
                    None => {
                        let labels = sdc.get_labels(&self.base_dir)?;
                        append_scrape_work_for_target_labels(&mut dst, swc, &labels, discovery_type);
                    }
                }
                anyhow::Ok(())
            });
            if let Err(e) = res {
                errorf!("skipping {} targets for job_name={} because of error: {:#}", discovery_type, swc.job_name, e);
                restore_prev_targets(&mut dst, start, &swc.job_name, &prev_by_job, discovery_type);
            }
        }
        dst
    }

    /// `visit_configs` calls its argument with the label getter of every SD config of a job.
    pub(crate) fn get_scrape_work_generic(
        &self,
        visit_configs: impl Fn(&ScrapeConfig, &mut dyn FnMut(&LabelsGetter)),
        discovery_type: &str,
        prev: &[Arc<ScrapeWork>],
    ) -> Targets {
        let prev_by_job = by_job(prev);
        let mut dst = Vec::with_capacity(prev.len());
        for (sc, swc) in self.jobs() {
            let start = dst.len();
            // The previous targets are kept only if the job has configs of this type and all
            // of them failed. Without configs the job has no targets of this type.
            let (mut has_configs, mut has_success) = (false, false);
            visit_configs(sc, &mut |get_labels| {
                has_configs = true;
                match get_labels(&self.base_dir) {
                    Ok(labels) => {
                        has_success = true;
                        append_scrape_work_for_target_labels(&mut dst, swc, &labels, discovery_type);
                    }
                    Err(e) => errorf!(
                        "skipping some {} targets for job_name={} because of error: {:#}",
                        discovery_type,
                        swc.job_name,
                        e
                    ),
                }
            });
            if has_configs && !has_success {
                restore_prev_targets(&mut dst, start, &swc.job_name, &prev_by_job, discovery_type);
            }
        }
        dst
    }
}
