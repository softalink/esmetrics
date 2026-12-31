//! The mode `opentsdb`.
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_backup::Context;
use esm_runtime::{clock, counter, redact};

use super::utils::{Stop, Workers, close_importer, prompt, wrap_err};
use crate::logf;
use crate::opentsdb::{Client, Meta, RetentionMeta, TimeRange};
use crate::pb::{ProgressBar, Template};
use crate::vm::{Importer, LabelPair, TimeSeries};

counter!(SERIES_TOTAL, "vmctl_opentsdb_migration_series_total");
counter!(SERIES_PROCESSED, "vmctl_opentsdb_migration_series_processed");
counter!(ERRORS_TOTAL, "vmctl_opentsdb_migration_errors_total");

pub struct OtsdbProcessor {
    pub client: Arc<Client>,
    pub importer: Arc<Importer>,
    pub concurrency: i64,
    pub is_verbose: bool,
}

/// A time range of a series.
struct QueryObj {
    series: Meta,
    retention: RetentionMeta,
    range: TimeRange,
    start_time: i64,
}

fn process(client: &Client, importer: &Importer, q: &QueryObj) -> Result<()> {
    let QueryObj { series, retention, range, start_time } = q;
    let (start, end) = (start_time.saturating_sub(range.start), start_time.saturating_sub(range.end));
    let data = client
        .get_data(series, retention, start, end)
        .with_context(|| format!("failed to collect data for {series} in {retention}:{range} :"))?;
    if data.timestamps.is_empty() {
        logf!("no data found for {series} in {retention}:{range}...skipping");
        return Ok(());
    }
    importer.input(TimeSeries {
        name: data.metric,
        label_pairs: data.tags.into_iter().map(|(name, value)| LabelPair { name, value }).collect(),
        timestamps: data.timestamps,
        values: data.values,
    })
}

impl OtsdbProcessor {
    pub fn run(self, ctx: &Context) -> Result<()> {
        let (client, importer) = (&self.client, &self.importer);
        let filters = client.filters.join(" ");
        logf!("Loading all metrics from OpenTSDB for filters:  [{filters}]");
        let mut metrics = Vec::new();
        for filter in &client.filters {
            let url = format!("{}/api/suggest?type=metrics&q={filter}&max={}", client.addr, client.limit);
            let found = client.find_metrics(&url);
            metrics.extend(found.with_context(|| format!("metric discovery failed for {:?}", redact::url(&url)))?);
        }
        if metrics.is_empty() {
            let quoted: Vec<String> = client.filters.iter().map(|f| format!("{f:?}")).collect();
            bail!("found no timeseries to import with filters [{}]", quoted.join(" "));
        }
        if !prompt(ctx, &format!("Found {} metrics to import. Continue?", metrics.len()))? {
            return Ok(());
        }
        importer.reset_stats();
        let start_time = if client.hard_ts != 0 { client.hard_ts } else { clock::now_millis().div_euclid(1000) };
        for metric in &metrics {
            self.process_metric(ctx, metric, start_time)?;
            logf!("{}", importer.stats());
        }
        close_importer(importer, self.is_verbose, || ERRORS_TOTAL.inc())?;
        logf!("Import finished!");
        logf!("{}", importer.stats());
        Ok(())
    }

    /// The workers are created per metric to reduce pressure against OpenTSDB.
    fn process_metric(&self, ctx: &Context, metric: &str, start_time: i64) -> Result<()> {
        logf!("Starting work on {metric}");
        let series = self.client.find_series(metric);
        let series = series.with_context(|| format!("couldn't retrieve series list for {metric}"))?;
        let ranges: usize = self.client.retentions.iter().map(|r| r.query_ranges.len()).sum();
        let queries = series.len() * ranges;
        SERIES_TOTAL.add(queries as u64);
        // As in Go, this bar can't be disabled.
        let bar = Arc::new(ProgressBar::new(Template::Default, queries as i64));
        bar.start();
        let workers = {
            let (client, importer, bar) = (Arc::clone(&self.client), Arc::clone(&self.importer), Arc::clone(&bar));
            let metric = metric.to_owned();
            let concurrency = self.concurrency.max(1) as usize;
            Workers::start(concurrency, concurrency, move |_, q: QueryObj| {
                process(&client, &importer, &q).map_err(|e| {
                    ERRORS_TOTAL.inc();
                    e.context(format!("couldn't retrieve series for {metric}"))
                })?;
                SERIES_PROCESSED.inc();
                bar.add(1);
                Ok(())
            })?
        };
        let sent = self.send_queries(ctx, &series, &workers, start_time);
        let finished = workers.finish();
        bar.finish();
        sent?;
        finished.map_err(|e| anyhow!("import process failed:\n{e:#}"))
    }

    fn send_queries(&self, ctx: &Context, series: &[Meta], workers: &Workers<QueryObj>, start_time: i64) -> Result<()> {
        for series in series {
            for retention in &self.client.retentions {
                for &range in &retention.query_ranges {
                    let (series, retention) = (series.clone(), retention.meta.clone());
                    let query = QueryObj { series, retention, range, start_time };
                    workers.send(query, Some(ctx), Some(&self.importer)).map_err(|stop| match stop {
                        Stop::Canceled => anyhow!("context canceled: context canceled"),
                        Stop::Worker(e) => {
                            ERRORS_TOTAL.inc();
                            e.context("opentsdb error")
                        }
                        Stop::Import(e) => wrap_err(e, self.is_verbose).context("import process failed"),
                    })?;
                }
            }
        }
        Ok(())
    }
}
