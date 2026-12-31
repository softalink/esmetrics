//! The mode `vm-native`.
mod request;
mod state;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use esm_backup::Context;
use esm_promql::searchutil::parse_metric_selector;
use esm_protocol::quote_bytes;
use esm_runtime::gofmt::{format_duration, quote};
use esm_runtime::{clock, counter, errorf, redact};
use parking_lot::Mutex;

use super::flags::{VM_NATIVE_FILTER_TIME_END, VM_NATIVE_FILTER_TIME_START};
use super::utils::{Stop, Workers, prompt};
use crate::backoff::Backoff;
use crate::barpool::{self, Bar};
use crate::esmctlutil::{byte_count_si, parse_time};
use crate::migrationstate::State;
use crate::native::{Client, Filter};
use crate::pb::Template;
use crate::stepper::{Range, split_date_range};
use crate::vm::{add_extra_labels_to_import_path, since};
use crate::{logf, stdlog};
use request::NativeRequest;
use state::new_native_unit;

const EXPORT_PATH: &str = "api/v1/export";
const IMPORT_PATH: &str = "api/v1/import";

counter!(METRICS_TOTAL, "vmctl_vm_native_migration_metrics_total");
counter!(METRICS_PROCESSED, "vmctl_vm_native_migration_metrics_processed");
counter!(REQUESTS_PLANNED, "vmctl_vm_native_migration_requests_planned");
counter!(REQUESTS_COMPLETED, "vmctl_vm_native_migration_requests_completed");
counter!(ERRORS_TOTAL, "vmctl_vm_native_migration_errors_total");
counter!(TENANTS_TOTAL, "vmctl_vm_native_migration_tenants_total");
counter!(TENANTS_PROCESSED, "vmctl_vm_native_migration_tenants_processed");
counter!(BYTES_TRANSFERRED_TOTAL, "vmctl_vm_native_migration_bytes_transferred_total");

pub struct VmNativeProcessor {
    pub filter: Filter,
    pub dst: Client,
    pub src: Client,
    pub backoff: Backoff,
    pub stats: Mutex<Stats>,
    pub rate_limit: i64,
    pub inter_cluster: bool,
    pub concurrency: usize,
    pub is_native: bool,
    pub disable_per_metric_requests: bool,
    /// The directory for the migration state file. The current working directory is used if empty.
    pub state_dir: String,
    /// Headers help to identify the migration params as they could carry tenant info or other params that are involved
    /// in routing.
    pub src_headers: String,
    pub dst_headers: String,
}

/// Statistic of processed data.
pub struct Stats {
    /// In monotonic nanoseconds.
    start_time: i64,
    bytes: u64,
    requests: u64,
    retries: u64,
}

impl Stats {
    pub fn new() -> Stats {
        Stats { start_time: clock::monotonic_nanos(), bytes: 0, requests: 0, retries: 0 }
    }
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = since(self.start_time);
        let bytes_per_s = if total.is_zero() { 0.0 } else { self.bytes as f64 / total.as_secs_f64() };
        write!(
            f,
            "EsMetrics importer stats:\n  \
             time spent while importing: {};\n  \
             total bytes: {};\n  \
             bytes/s: {};\n  \
             requests: {};\n  \
             requests retries: {};",
            format_duration(total),
            byte_count_si(self.bytes),
            byte_count_si(bytes_per_s as u64),
            self.requests,
            self.retries
        )
    }
}

/// The addresses for a tenant.
struct Urls {
    src: String,
    dst: String,
}

/// Returns `filter` for the metric with the given name.
fn build_match_with_filter(filter: &str, metric_name: &str) -> Result<String> {
    let filterss = parse_metric_selector(filter)?;
    if filter == metric_name || metric_name.is_empty() {
        return Ok(filter.to_owned());
    }
    let name_filter = format!("__name__={}", quote(metric_name));
    let selectors = filterss.iter().map(|filters| {
        let filters = filters.iter().filter(|tf| !tf.key.is_empty()).map(|tf| {
            let op = match (tf.is_negative, tf.is_regexp) {
                (true, true) => "!~",
                (true, false) => "!=",
                (false, true) => "=~",
                (false, false) => "=",
            };
            format!("{}{op}{}", String::from_utf8_lossy(&tf.key), quote_bytes(&tf.value))
        });
        filters.chain([name_filter.clone()]).collect::<Vec<_>>().join(",")
    });
    Ok(format!("{{{}}}", selectors.collect::<Vec<_>>().join(" or ")))
}

impl VmNativeProcessor {
    pub fn run(self, ctx: &Context) -> Result<()> {
        *self.stats.lock() = Stats::new();
        let parse =
            |flag: &str, s: &str| parse_time(s).with_context(|| format!("failed to parse {flag}, provided: {s}"));
        let start = parse(VM_NATIVE_FILTER_TIME_START, &self.filter.time_start)?;
        let end = parse(VM_NATIVE_FILTER_TIME_END, &self.filter.time_end)?;

        // The state isn't tracked without per-metric requests, since there is no distinct metric names to track.
        let state = (!self.disable_per_metric_requests).then(|| self.load_state(start, end)).transpose()?;
        let state = state.map(Arc::new);

        let ranges = match self.filter.chunk.as_str() {
            "" => vec![[start, end]],
            chunk => split_date_range(start, end, chunk, self.filter.time_reverse)
                .context("failed to create date ranges for the given time filters")?,
        };
        let mut tenants = vec![String::new()];
        if self.inter_cluster {
            logf!("Discovering tenants...");
            tenants = self.src.get_source_tenants(ctx, &self.filter).context("failed to get tenants")?;
            let question = format!("The following tenants were discovered: [{}].\n Continue?", tenants.join(" "));
            if !prompt(ctx, &question)? {
                return Ok(());
            }
            TENANTS_TOTAL.set(tenants.len() as u64);
        }
        let this = Arc::new(self);
        for tenant_id in &tenants {
            this.run_backfilling(ctx, state.as_ref(), tenant_id, &ranges).map_err(|e| {
                ERRORS_TOTAL.inc();
                e.context("migration failed")
            })?;
            if this.inter_cluster {
                TENANTS_PROCESSED.inc();
            }
        }
        logf!("Import finished!");
        logf!("{}", this.stats.lock());
        Ok(())
    }

    fn urls(&self, tenant_id: &str) -> Result<Urls> {
        let suffix = if self.is_native { "/native" } else { "" };
        let export_path = format!("{EXPORT_PATH}{suffix}");
        let import_path = add_extra_labels_to_import_path(&format!("{IMPORT_PATH}{suffix}"), &self.dst.extra_labels)
            .context("failed to add labels to import path")?;
        let (src, dst) = (&self.src.addr, &self.dst.addr);
        Ok(if self.inter_cluster {
            Urls {
                src: format!("{src}/select/{tenant_id}/prometheus/{export_path}"),
                dst: format!("{dst}/insert/{tenant_id}/prometheus/{import_path}"),
            }
        } else {
            Urls { src: format!("{src}/{export_path}"), dst: format!("{dst}/{import_path}") }
        })
    }

    /// Migrates data of the tenant on `ranges`. Requests already done according to `state` are skipped.
    fn run_backfilling(
        self: &Arc<Self>,
        ctx: &Context,
        state: Option<&Arc<State>>,
        tenant_id: &str,
        ranges: &[Range],
    ) -> Result<()> {
        let urls = self.urls(tenant_id)?;
        let tenant_hint = if self.inter_cluster { format!(" for tenant {tenant_id}") } else { String::new() };
        stdlog::write("\n"); // extra line for better output formatting
        logf!(
            "Initing import process from {:?} to {:?} with filter {}{tenant_hint}",
            redact::url(&urls.src),
            redact::url(&urls.dst),
            self.filter
        );
        if ranges.len() > 1 {
            let (n, chunk) = (ranges.len(), &self.filter.chunk);
            logf!("Selected time range will be split into {n} ranges according to {chunk:?} step");
        }

        let mut metrics = BTreeMap::from([(String::new(), ranges.to_vec())]);
        let (mut template, mut found_series, mut done_count) = (Template::SingleProcess, String::new(), 0);
        if let Some(state) = state {
            template = Template::Titled(format!("Requests to make{tenant_hint}"));
            metrics = self.explore(ctx, tenant_id, ranges).context("failed to explore metric names")?;
            if metrics.is_empty() {
                let hint = if tenant_id.is_empty() { String::new() } else { format!(" for tenant id: {tenant_id}") };
                logf!("no metrics found{hint}");
                return Ok(());
            }
            let units = metrics.iter().flat_map(|(name, ranges)| ranges.iter().map(move |r| (name, r)));
            done_count = units.filter(|(name, r)| state.is_done(&new_native_unit(tenant_id, name, r))).count();
        }
        let requests_to_make: usize = metrics.values().map(Vec::len).sum();
        if let Some(state) = state {
            found_series = format!(
                "Found {} unique metric names to import. Total import/export requests to make {requests_to_make}, \
                 {done_count} already done (tracked in {:?})",
                metrics.len(),
                state.path()
            );
            METRICS_TOTAL.add(metrics.len() as u64);
            if done_count == requests_to_make {
                logf!("{found_series}. Nothing to migrate");
                return Ok(());
            }
        }
        if self.inter_cluster {
            // do not prompt for intercluster because there could be many tenants,
            // and we don't want to interrupt the process when moving to the next tenant.
            logf!("{found_series}");
        } else if !prompt(ctx, &format!("{found_series}. Continue?"))? {
            return Ok(());
        }

        REQUESTS_PLANNED.add((requests_to_make - done_count) as u64);
        let bar = Arc::new(barpool::new_single_progress(template, requests_to_make));
        bar.add(done_count as i64);
        bar.start();
        let result = self.send_requests(ctx, state, tenant_id, metrics, urls, &bar);
        bar.finish();
        result
    }

    fn send_requests(
        self: &Arc<Self>,
        ctx: &Context,
        state: Option<&Arc<State>>,
        tenant_id: &str,
        metrics: BTreeMap<String, Vec<Range>>,
        urls: Urls,
        bar: &Arc<Bar>,
    ) -> Result<()> {
        let workers = {
            let (this, ctx, state, bar) = (Arc::clone(self), ctx.clone(), state.cloned(), Arc::clone(bar));
            Workers::start(self.concurrency, 0, move |_, r: NativeRequest| {
                this.process(&ctx, state.as_deref(), &r, &urls, &bar)
            })?
        };
        // any error breaks the import
        for (name, ranges) in metrics {
            let match_ = match build_match_with_filter(&self.filter.match_, &name) {
                Ok(m) => m,
                Err(e) => {
                    errorf!("failed to build filter {:?} for metric name {:?}: {:#}", self.filter.match_, name, e);
                    continue;
                }
            };
            for range in &ranges {
                let unit = state.map(|_| new_native_unit(tenant_id, &name, range));
                if let (Some(state), Some(unit)) = (state, &unit)
                    && state.is_done(unit)
                {
                    continue;
                }
                let [start, end] = range.map(|t| t.rfc3339());
                let filter = Filter { match_: match_.clone(), time_start: start, time_end: end, ..Filter::default() };
                workers.send(NativeRequest { filter, unit }, Some(ctx), None).map_err(|stop| match stop {
                    Stop::Worker(e) => e.context("export/import error"),
                    Stop::Canceled | Stop::Import(_) => anyhow!("context canceled"),
                })?;
            }
            if state.is_some() {
                METRICS_PROCESSED.inc();
            }
        }
        workers.finish().context("import process failed")
    }

    /// Returns the names of the metrics with the ranges in which they have samples.
    fn explore(&self, ctx: &Context, tenant_id: &str, ranges: &[Range]) -> Result<BTreeMap<String, Vec<Range>>> {
        logf!("Exploring metrics...");
        let bar = barpool::new_single_progress(Template::Titled("Explore requests to make".to_owned()), ranges.len());
        bar.start();
        let mut metrics: BTreeMap<String, Vec<Range>> = BTreeMap::new();
        let result = ranges.iter().try_for_each(|&range| {
            let [start, end] = range;
            let names = self.src.explore(ctx, &self.filter, tenant_id, start, end).with_context(|| {
                format!("cannot get metrics from {} on interval {start}-{end}", self.src.shown_addr())
            })?;
            for name in names {
                metrics.entry(name).or_default().push(range);
            }
            bar.increment();
            Ok(())
        });
        bar.finish();
        result.map(|()| metrics)
    }
}

#[cfg(test)]
mod tests;
