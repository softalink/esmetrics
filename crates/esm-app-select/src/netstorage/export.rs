//! `ExportBlocks`: passing the blocks of the matching series to a callback.
use std::thread;

use anyhow::{Context, Result, anyhow};
use esm_app_storage::SearchGuard;
use esm_promql::searchutil::Deadline;
use esm_runtime::cgroup;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::SearchQuery;
use esm_storage::storage::block::Block;
use esm_storage::storage::partition::CancelCheck;
use parking_lot::Mutex;

use super::NetStorage;

/// Processes a block with the marshaled metric name on the worker with the given id.
///
/// The block is marshaled and may have samples outside the requested time range.
pub type BlockFn<'a> = dyn Fn(&[u8], &mut Block, usize) -> Result<()> + Sync + 'a;

/// The search shared by the workers. They take the blocks from it in turn.
struct Feed<'a> {
    sr: SearchGuard<'a>,
    blocks_read: usize,
    samples: usize,
    /// The first error. Nothing is read after it.
    err: Option<anyhow::Error>,
    is_done: bool,
}

impl Feed<'_> {
    /// Moves to the next block and returns false if the worker has to stop.
    fn next_block(&mut self, ctx: CancelCheck<'_>) -> bool {
        if self.is_done {
            return false;
        }
        match ctx().and_then(|()| self.sr.next_metric_block(ctx)) {
            Ok(true) => true,
            Ok(false) => {
                self.is_done = true;
                false
            }
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    fn fail(&mut self, e: anyhow::Error) {
        self.is_done = true;
        self.err.get_or_insert(e);
    }
}

fn run_worker(feed: &Mutex<Feed>, ctx: CancelCheck<'_>, f: &BlockFn, worker_id: usize) {
    let mut metric_name = Vec::new();
    let mut block = Block::default();
    loop {
        let mut guard = feed.lock();
        if !guard.next_block(ctx) {
            return;
        }
        let Some(br) = guard.sr.block_ref().cloned() else {
            return guard.fail(anyhow!("BUG: missing block"));
        };
        metric_name.clear();
        metric_name.extend_from_slice(guard.sr.metric_name());
        guard.blocks_read += 1;
        guard.samples += br.rows_count();
        drop(guard);

        br.must_read_block(&mut block);
        if let Err(e) = f(&metric_name, &mut block, worker_id) {
            return feed.lock().fail(e);
        }
    }
}

impl NetStorage {
    /// The maximum number of workers of [`Self::export_blocks`].
    pub fn max_export_workers() -> usize {
        cgroup::available_cpus().max(1)
    }

    /// Calls `f` for every block of the series matching `sq` from up to
    /// [`Self::max_export_workers`] threads. Every thread holds a single block in memory.
    pub fn export_blocks(&self, qt: &Tracer, sq: &SearchQuery, deadline: &Deadline, f: &BlockFn) -> Result<()> {
        Self::traced(qt, deadline, format_args!("export blocks: {sq}"), |qt, ctx| {
            if let Some(e) = deadline.err() {
                return Err(e.context("context error before starting data export"));
            }
            let sr = self.vms.get_search(ctx, qt, sq)?;
            let feed = Mutex::new(Feed { sr, blocks_read: 0, samples: 0, err: None, is_done: false });
            thread::scope(|scope| {
                for id in 1..Self::max_export_workers() {
                    let feed = &feed;
                    let builder = thread::Builder::new().name("vmselect-export".to_owned());
                    if builder.spawn_scoped(scope, move || run_worker(feed, ctx, f, id)).is_err() {
                        // The running threads take over the work.
                        break;
                    }
                }
                run_worker(&feed, ctx, f, 0);
            });
            let feed = feed.into_inner();
            qt.printf(format_args!("export blocks={}, samples={}", feed.blocks_read, feed.samples));
            let Some(e) = feed.err else { return Ok(()) };
            match deadline.err() {
                Some(e) => Err(e).context("context error during the query"),
                None => Err(e).with_context(|| format!("search error after reading {} data blocks", feed.blocks_read)),
            }
        })
    }
}
