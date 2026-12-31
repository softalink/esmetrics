//! The mode `thanos`.
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use esm_backup::Context;
use esm_runtime::counter;
use parking_lot::Mutex;

use super::prometheus::convert_series;
use super::utils::{Workers, close_importer, prompt};
use crate::barpool::{self, Bar};
use crate::logf;
use crate::thanos::{AggrType, BlockInfo, Client, RESOLUTION_RAW};
use crate::vm::Importer;

counter!(BLOCKS_TOTAL, "vmctl_thanos_migration_blocks_total");
counter!(BLOCKS_PROCESSED, "vmctl_thanos_migration_blocks_processed");
counter!(ERRORS_TOTAL, "vmctl_thanos_migration_errors_total");

pub struct ThanosProcessor {
    pub client: Arc<Client>,
    pub importer: Arc<Importer>,
    pub concurrency: i64,
    pub is_verbose: bool,
    pub aggr_types: Vec<AggrType>,
}

#[derive(Clone, Copy, Default)]
struct Counts {
    blocks: u64,
    series: u64,
    samples: u64,
}

fn is_raw(b: &BlockInfo) -> bool {
    b.resolution == RESOLUTION_RAW
}

fn aggr_name(aggr_type: Option<AggrType>) -> String {
    aggr_type.map_or_else(|| "<unknown>".to_owned(), |t| t.to_string())
}

/// Imports all the series of the block.
fn process(client: &Client, importer: &Importer, b: &BlockInfo, aggr_type: Option<AggrType>) -> Result<Counts> {
    // Add resolution and aggregate type suffix to metric name for downsampled blocks
    let suffix = match aggr_type {
        Some(t) if !is_raw(b) => format!(":{}:{t}", b.resolution),
        _ => String::new(),
    };
    let mut counts = Counts::default();
    for series in client.read(b)? {
        let ts = convert_series(&series?, &b.block, &suffix)?;
        counts.samples += ts.timestamps.len() as u64;
        counts.series += 1;
        importer.input(ts)?;
    }
    Ok(counts)
}

impl ThanosProcessor {
    pub fn run(mut self, ctx: &Context) -> Result<()> {
        if self.aggr_types.is_empty() {
            self.aggr_types = AggrType::ALL.to_vec();
        }
        let names: Vec<String> = self.aggr_types.iter().map(ToString::to_string).collect();
        logf!("Processing blocks with aggregate types: [{}]", names.join(" "));

        // The blocks are the same for all types
        let blocks = self.client.explore(Some(self.aggr_types[0])).context("explore failed")?;
        if blocks.is_empty() {
            bail!("found no blocks to import");
        }
        let found = blocks.len();
        let (raw, downsampled): (Vec<_>, Vec<_>) = blocks.into_iter().partition(is_raw);
        let (raw_count, downsampled_count) = (raw.len(), downsampled.len());
        logf!("Found {raw_count} raw blocks and {downsampled_count} downsampled blocks");
        let question = format!(
            "Found {found} blocks to import ({raw_count} raw + {downsampled_count} downsampled with {} aggregate types). \
             Continue?",
            self.aggr_types.len()
        );
        if !prompt(ctx, &question)? {
            return Ok(());
        }
        // They are opened again for each type.
        drop(downsampled);

        // Raw blocks are processed once, downsampled blocks are processed once per aggregate type.
        let passes = raw_count + downsampled_count * self.aggr_types.len();
        BLOCKS_TOTAL.add(passes as u64);
        let bar = Arc::new(barpool::add_with_title("Processing blocks", passes));
        let _running = barpool::start()?;
        self.importer.reset_stats();

        let mut phases = Vec::new();
        if !raw.is_empty() {
            logf!("Processing raw blocks (resolution=0)...");
            let counts = self.process_blocks(raw, None, &bar).context("migration failed for raw blocks")?;
            phases.push(("raw".to_owned(), counts));
        }
        if downsampled_count > 0 {
            for &aggr_type in &self.aggr_types {
                phases.extend(self.process_aggregate(aggr_type, &bar)?);
            }
        }

        logf!("Migration statistics ({raw_count} raw blocks, {downsampled_count} downsampled blocks):");
        let mut total = Counts::default();
        for (name, Counts { series, samples, .. }) in phases {
            logf!("  {name}: {series} series, {samples} samples");
            total.series += series;
            total.samples += samples;
        }
        logf!("  total: {} series, {} samples", total.series, total.samples);

        // Wait for all buffers to flush
        close_importer(&self.importer, self.is_verbose, || ERRORS_TOTAL.inc())?;
        logf!("Import finished!");
        logf!("{}", self.importer.stats());
        Ok(())
    }

    /// Imports an aggregate of the downsampled blocks.
    fn process_aggregate(&self, aggr_type: AggrType, bar: &Arc<Bar>) -> Result<Option<(String, Counts)>> {
        logf!("Processing downsampled blocks with aggregate type: {aggr_type}");
        let blocks = self.client.explore(Some(aggr_type));
        let mut blocks = blocks.with_context(|| format!("explore failed for aggr type {aggr_type}"))?;
        blocks.retain(|b| !is_raw(b));
        if blocks.is_empty() {
            logf!("No downsampled blocks found for aggregate type {aggr_type}, skipping");
            return Ok(None);
        }
        logf!("Processing {} blocks for aggregate type: {aggr_type}", blocks.len());
        let counts = self
            .process_blocks(blocks, Some(aggr_type), bar)
            .with_context(|| format!("migration failed for aggr type {aggr_type}"))?;
        Ok(Some((aggr_type.to_string(), counts)))
    }

    fn process_blocks(&self, blocks: Vec<BlockInfo>, aggr_type: Option<AggrType>, bar: &Arc<Bar>) -> Result<Counts> {
        let total = Arc::new(Mutex::new(Counts::default()));
        let block_count = blocks.len();
        let workers = {
            let (client, importer) = (Arc::clone(&self.client), Arc::clone(&self.importer));
            let (total, bar) = (Arc::clone(&total), Arc::clone(bar));
            Workers::start(self.concurrency.max(1) as usize, 0, move |worker_id, b: BlockInfo| {
                let id = b.block.meta().ulid.to_string();
                let counts = process(&client, &importer, &b, aggr_type).map_err(|e| {
                    ERRORS_TOTAL.inc();
                    e.context(format!("read failed for block {id:?} with aggr {}", aggr_name(aggr_type)))
                })?;
                let mut total = total.lock();
                total.blocks += 1;
                total.series += counts.series;
                total.samples += counts.samples;
                logf!(
                    "[Worker {worker_id}] Block {}: {} series, {} samples | Total: {}/{block_count} blocks, {} series, \
                     {} samples",
                    &id[..8],
                    counts.series,
                    counts.samples,
                    total.blocks,
                    total.series,
                    total.samples
                );
                drop(total);
                BLOCKS_PROCESSED.inc();
                bar.increment();
                Ok(())
            })?
        };
        // any error breaks the import
        for b in blocks {
            workers
                .send(b, None, Some(&self.importer))
                .map_err(|stop| stop.into_error("thanos error", self.is_verbose, &ERRORS_TOTAL))?;
        }
        workers.finish().context("import process failed")?;
        let total = *total.lock();
        Ok(total)
    }
}
