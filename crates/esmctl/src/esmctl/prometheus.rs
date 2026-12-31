//! The modes `prometheus` and `mimir`.
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use esm_backup::Context;
use esm_runtime::counter;

use super::utils::{Workers, close_importer, prompt};
use crate::prometheus::Filter;
use crate::tsdb::{Block, Series, Ulid};
use crate::vm::{Importer, LabelPair, TimeSeries};
use crate::{barpool, logf, mimir, prometheus};

counter!(BLOCKS_TOTAL, "vmctl_prometheus_migration_blocks_total");
counter!(BLOCKS_PROCESSED, "vmctl_prometheus_migration_blocks_processed");
counter!(ERRORS_TOTAL, "vmctl_prometheus_migration_errors_total");

/// Fetches and reads snapshot blocks.
pub trait Runner: Send + Sync + 'static {
    type Block: Send + 'static;

    /// Finds the blocks to import.
    fn explore(&self) -> Result<Vec<Self::Block>>;

    /// Calls `f` with the open block.
    fn with_block(&self, block: &Self::Block, f: &mut dyn FnMut(&Block, &Filter) -> Result<()>) -> Result<()>;

    fn block_id(block: &Self::Block) -> Ulid;
}

impl Runner for prometheus::Client {
    type Block = Block;

    fn explore(&self) -> Result<Vec<Block>> {
        prometheus::Client::explore(self)
    }

    fn with_block(&self, block: &Block, f: &mut dyn FnMut(&Block, &Filter) -> Result<()>) -> Result<()> {
        f(block, self.filter())
    }

    fn block_id(block: &Block) -> Ulid {
        block.meta().ulid
    }
}

impl Runner for mimir::Client {
    type Block = mimir::LazyBlockReader;

    fn explore(&self) -> Result<Vec<Self::Block>> {
        mimir::Client::explore(self)
    }

    fn with_block(&self, block: &Self::Block, f: &mut dyn FnMut(&Block, &Filter) -> Result<()>) -> Result<()> {
        let opened = block
            .open()
            .context("cannot get BlockMeta")
            .context("failed to read block")
            .context("failed to read block")?;
        f(&opened.block, self.filter())
    }

    fn block_id(block: &Self::Block) -> Ulid {
        block.shown_id()
    }
}

/// Converts the series of a block. `suffix` is added to its name.
pub fn convert_series(series: &Series<'_>, block: &Block, suffix: &str) -> Result<TimeSeries> {
    let mut name = "";
    let mut label_pairs = Vec::with_capacity(series.labels.len());
    for (label, value) in &series.labels {
        if label == "__name__" {
            name = value;
        } else {
            label_pairs.push(LabelPair { name: label.clone(), value: value.clone() });
        }
    }
    if name.is_empty() {
        bail!("failed to find `__name__` label in labelset for block {}", block.meta().ulid);
    }
    let (timestamps, values) = series.floats()?;
    Ok(TimeSeries { name: format!("{name}{suffix}"), label_pairs, timestamps, values })
}

pub struct PrometheusProcessor<R> {
    pub client: R,
    pub importer: Arc<Importer>,
    /// The number of concurrently running snapshot block readers.
    pub concurrency: i64,
    pub is_verbose: bool,
}

impl<R: Runner> PrometheusProcessor<R> {
    pub fn run(self, ctx: &Context) -> Result<()> {
        let blocks = self.client.explore().context("explore failed")?;
        if blocks.is_empty() {
            bail!("found no blocks to import");
        }
        if !prompt(ctx, &format!("Found {} blocks to import. Continue?", blocks.len()))? {
            return Ok(());
        }
        let importer = Arc::clone(&self.importer);
        self.process_blocks(ctx, blocks).context("migration failed")?;
        logf!("Import finished!");
        logf!("{}", importer.stats());
        Ok(())
    }

    fn process(&self, ctx: &Context, block: &R::Block) -> Result<()> {
        self.client.with_block(block, &mut |block, filter| {
            // Later on, the import is stopped by closing the importer.
            ctx.check()
                .context("get postings offset entry")
                .with_context(|| format!("block: {}", block.meta().ulid))?;
            for series in filter.select(block)? {
                self.importer.input(convert_series(&series?, block, "")?)?;
            }
            Ok(())
        })
    }

    fn process_blocks(self, ctx: &Context, blocks: Vec<R::Block>) -> Result<()> {
        BLOCKS_TOTAL.add(blocks.len() as u64);
        let bar = barpool::add_with_title("Processing blocks", blocks.len());
        let _running = barpool::start()?;
        self.importer.reset_stats();
        let (importer, is_verbose) = (Arc::clone(&self.importer), self.is_verbose);
        let ctx = ctx.clone();
        // Go hangs without workers.
        let workers = Workers::start(self.concurrency.max(1) as usize, 0, move |_, block: R::Block| {
            self.process(&ctx, &block).map_err(|e| {
                ERRORS_TOTAL.inc();
                e.context(format!("cannot read block \"{}\"", R::block_id(&block)))
            })?;
            // This closes the block and removes temporary files.
            drop(block);
            BLOCKS_PROCESSED.inc();
            bar.increment();
            Ok(())
        })?;
        // any error breaks the import
        for block in blocks {
            workers
                .send(block, None, Some(&importer))
                .map_err(|stop| stop.into_error("prometheus error", is_verbose, &ERRORS_TOTAL))?;
        }
        let result = workers.finish().context("import process failed");
        // wait for all buffers to flush
        close_importer(&importer, is_verbose, || ERRORS_TOTAL.inc())?;
        result
    }
}
