//! The mode `remote-read`.
use std::sync::Arc;

use anyhow::{Context as _, Result};
use esm_backup::Context;
use esm_runtime::counter;

use super::utils::{Workers, close_importer, prompt};
use crate::gotime::Time;
use crate::remoteread::{Client, Filter};
use crate::stepper::{Range, split_date_range};
use crate::vm::Importer;
use crate::{barpool, logf};

counter!(RANGES_TOTAL, "vmctl_remote_read_migration_ranges_total");
counter!(RANGES_PROCESSED, "vmctl_remote_read_migration_ranges_processed");
counter!(ERRORS_TOTAL, "vmctl_remote_read_migration_errors_total");

pub struct RemoteReadProcessor {
    pub src: Client,
    pub dst: Arc<Importer>,
    pub time_start: Time,
    pub time_end: Option<Time>,
    /// The step for splitting the time range.
    pub chunk: String,
    pub time_reverse: bool,
    pub concurrency: i64,
    pub is_verbose: bool,
}

impl RemoteReadProcessor {
    pub fn run(self, ctx: &Context) -> Result<()> {
        self.dst.reset_stats();
        let start = self.time_start;
        let end = self.time_end.unwrap_or_else(|| Time::now(start.zone));
        let ranges = split_date_range(start, end, &self.chunk, self.time_reverse)
            .context("failed to create date ranges for the given time filters")?;
        let question = format!(
            "Selected time range \"{start}\" - \"{end}\" will be split into {} ranges according to {:?} step. Continue?",
            ranges.len(),
            self.chunk
        );
        if !prompt(ctx, &question)? {
            return Ok(());
        }
        RANGES_TOTAL.add(ranges.len() as u64);
        let bar = barpool::add_with_title("Processing ranges", ranges.len());
        let running = barpool::start()?;
        let dst = Arc::clone(&self.dst);
        let result = self.process_ranges(ctx, ranges, bar);
        // These are logged after errors, too.
        drop(running);
        logf!("Import finished!");
        logf!("{}", dst.stats());
        result
    }

    fn process_ranges(self, ctx: &Context, ranges: Vec<Range>, bar: barpool::Bar) -> Result<()> {
        let (dst, is_verbose, ctx) = (Arc::clone(&self.dst), self.is_verbose, ctx.clone());
        let workers = Workers::start(self.concurrency.max(1) as usize, 0, move |_, filter: Filter| {
            self.process(&ctx, &filter).map_err(|e| {
                ERRORS_TOTAL.inc();
                e.context("request failed for")
            })?;
            RANGES_PROCESSED.inc();
            bar.increment();
            Ok(())
        })?;
        for [start, end] in ranges {
            let filter = Filter { start_timestamp_ms: start.unix_millis(), end_timestamp_ms: end.unix_millis() };
            workers
                .send(filter, None, Some(&dst))
                .map_err(|stop| stop.into_error("remote read error", is_verbose, &ERRORS_TOTAL))?;
        }
        let result = workers.finish().context("import process failed");
        close_importer(&dst, is_verbose, || ERRORS_TOTAL.inc())?;
        result
    }

    fn process(&self, ctx: &Context, filter: &Filter) -> Result<()> {
        self.src.read(ctx, filter, &mut |series| {
            let Filter { start_timestamp_ms: start, end_timestamp_ms: end } = filter;
            self.dst
                .input(series)
                .with_context(|| format!("failed to read data for time range start: {start}, end: {end}"))
        })
    }
}
