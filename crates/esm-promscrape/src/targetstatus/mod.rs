//! The statuses of the active targets and the dropped ones, shown on `/targets`,
//! `/service-discovery` and `/api/v1/targets`.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use esm_runtime::metrics::{get_or_create_gauge, unregister_metric};
use esm_runtime::panicf;
use parking_lot::Mutex;

use crate::scrapework::ScrapeWorker;

mod dropped;
mod handlers;
pub(crate) mod html;
mod labels;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use dropped::DroppedTargets;
pub(crate) use dropped::{DropReason, dropped_targets};
pub(crate) use handlers::{get_metric_relabel_context_by_target_id, get_target_relabel_context_by_target_id};
pub use handlers::{
    write_api_v1_targets, write_human_readable_targets_status, write_service_discovery, write_target_response,
};
pub(crate) use labels::CompressedLabels;

#[derive(Clone)]
pub(crate) struct TargetStatus {
    pub sw: Arc<ScrapeWorker>,
    pub up: bool,
    /// Unix milliseconds of the last scrape; 0 before it.
    pub scrape_time: i64,
    pub scrape_duration_msecs: i64,
    pub scrape_response_size: usize,
    pub samples_scraped: usize,
    pub scrapes_total: u64,
    pub scrapes_failed: u64,
    pub err: Option<String>,
}

impl TargetStatus {
    pub(crate) fn new(sw: Arc<ScrapeWorker>) -> TargetStatus {
        TargetStatus {
            sw,
            up: false,
            scrape_time: 0,
            scrape_duration_msecs: 0,
            scrape_response_size: 0,
            samples_scraped: 0,
            scrapes_total: 0,
            scrapes_failed: 0,
            err: None,
        }
    }

    pub(crate) fn duration_from_last_scrape(&self) -> String {
        if self.scrape_time <= 0 {
            return "never scraped".to_owned();
        }
        let msecs = esm_runtime::clock::now_millis() - self.scrape_time;
        format!("{:.3}s ago", msecs as f64 / 1e3)
    }

    pub(crate) fn size_from_last_scrape(&self) -> String {
        size_string(self.scrape_response_size)
    }
}

pub(crate) fn size_string(size: usize) -> String {
    match size {
        0 => "never scraped".to_owned(),
        1..1024 => format!("{size}B"),
        _ => format!("{}KiB", size.div_ceil(1024)),
    }
}

#[derive(Default)]
struct Inner {
    /// By the address of the worker.
    targets: HashMap<usize, TargetStatus>,
    job_names: Vec<String>,
    up_by_job: HashMap<String, i64>,
    down_by_job: HashMap<String, i64>,
}

#[derive(Default)]
pub(crate) struct TargetStatusMap {
    inner: Mutex<Inner>,
}

static TSM_GLOBAL: LazyLock<TargetStatusMap> = LazyLock::new(TargetStatusMap::default);

pub(crate) fn tsm_global() -> &'static TargetStatusMap {
    &TSM_GLOBAL
}

fn key(sw: &Arc<ScrapeWorker>) -> usize {
    Arc::as_ptr(sw) as usize
}

fn job_metric(job: &str, status: &str) -> String {
    format!("vm_promscrape_scrape_pool_targets{{scrape_job={job:?}, status={status:?}}}")
}

impl TargetStatusMap {
    /// Registers the metrics of the new jobs and drops those of the removed ones.
    pub(crate) fn register_job_names(&self, job_names: Vec<String>) {
        let mut inner = self.inner.lock();
        let prev: HashSet<String> = inner.job_names.drain(..).collect();
        let current: HashSet<&String> = job_names.iter().collect();
        for job in prev.iter().filter(|j| !current.contains(j)) {
            unregister_metric(&job_metric(job, "up"));
            unregister_metric(&job_metric(job, "down"));
        }
        for job in job_names.iter().filter(|j| !prev.contains(*j)) {
            for (status, up) in [("up", true), ("down", false)] {
                let job_name = job.clone();
                get_or_create_gauge(&job_metric(job, status), move || {
                    let inner = tsm_global().inner.lock();
                    let by_job = if up { &inner.up_by_job } else { &inner.down_by_job };
                    by_job.get(&job_name).copied().unwrap_or(0) as f64
                });
            }
        }
        inner.job_names = job_names;
    }

    pub(crate) fn register(&self, sw: &Arc<ScrapeWorker>) {
        let mut inner = self.inner.lock();
        inner.targets.insert(key(sw), TargetStatus::new(Arc::clone(sw)));
        *inner.down_by_job.entry(sw.config().job_name_original.clone()).or_default() += 1;
    }

    pub(crate) fn unregister(&self, sw: &Arc<ScrapeWorker>) {
        let job = &sw.config().job_name_original;
        let mut inner = self.inner.lock();
        let Some(ts) = inner.targets.remove(&key(sw)) else {
            panicf!("BUG: missing Register() call for the target {:?}", job);
        };
        let by_job = if ts.up { &mut inner.up_by_job } else { &mut inner.down_by_job };
        *by_job.entry(job.clone()).or_default() -= 1;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update(
        &self,
        sw: &Arc<ScrapeWorker>,
        up: bool,
        scrape_time: i64,
        duration_msecs: i64,
        response_size: usize,
        samples_scraped: usize,
        err: Option<String>,
    ) {
        let job = &sw.config().job_name_original;
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        let Some(ts) = inner.targets.get_mut(&key(sw)) else {
            panicf!("BUG: missing Register() call for the target {:?}", job);
        };
        if up != ts.up {
            let delta = if up { 1 } else { -1 };
            *inner.up_by_job.entry(job.clone()).or_default() += delta;
            *inner.down_by_job.entry(job.clone()).or_default() -= delta;
        }
        ts.up = up;
        ts.scrape_time = scrape_time;
        ts.scrape_duration_msecs = duration_msecs;
        ts.samples_scraped = samples_scraped;
        ts.scrape_response_size = response_size;
        ts.scrapes_total += 1;
        if !up {
            ts.scrapes_failed += 1;
        }
        ts.err = err;
    }

    pub(crate) fn find(&self, mut matches: impl FnMut(&ScrapeWorker) -> bool) -> Option<Arc<ScrapeWorker>> {
        let inner = self.inner.lock();
        inner.targets.values().find(|ts| matches(&ts.sw)).map(|ts| Arc::clone(&ts.sw))
    }

    /// The number of targets of the scraper group which are up, or down.
    pub(crate) fn status_by_group(&self, group: &str, up: bool) -> usize {
        let inner = self.inner.lock();
        inner.targets.values().filter(|ts| ts.sw.target.group == group && ts.up == up).count()
    }

    pub(crate) fn statuses(&self) -> Vec<TargetStatus> {
        self.inner.lock().targets.values().cloned().collect()
    }

    fn job_names(&self) -> Vec<String> {
        self.inner.lock().job_names.clone()
    }
}
