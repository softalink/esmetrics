//! Passing the blocks of a search on without storing them: `ExportBlocks` and `PrepareProcessRawBlocks`.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use crossbeam_channel::{Receiver, SendTimeoutError, Sender, select_biased};
use esm_runtime::cgroup;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::block::Block;
use esm_storage::storage::{SearchQuery, TenantToken};
use parking_lot::Mutex;

use super::api::marshal_tenant_labels;
use super::calls::BlockHandler;
use super::context::{RequestContext, StopGuard};
use super::nodes::StorageNodes;
use super::search::{PARTIAL_SEARCH_RESULTS, search_tenants};
use super::shard::RawBlock;
use super::tenant_filters::resolve_tenants;
use super::threads;
use super::unpack::split_tenant;

/// Processes a block with the marshaled metric name, which has no tenant, on the worker with the given id.
///
/// The block is marshaled and may have samples outside the requested time range.
pub type BlockFn<'a> = dyn Fn(&[u8], &mut Block, usize) -> Result<()> + Sync + 'a;

/// The number of blocks waiting for a consumer.
const QUEUE_SIZE: usize = 8;
/// How often a node waiting for a consumer checks whether the request is stopped.
const STOP_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// Sends the blocks of a node to a consumer.
struct BlockSender {
    blocks: Sender<Vec<u8>>,
    /// The buffers of processed blocks.
    free_buffers: Receiver<Vec<u8>>,
    ctx: RequestContext,
}

impl BlockHandler for BlockSender {
    fn process(&mut self, block: &[u8]) -> Result<()> {
        let mut buf = self.free_buffers.try_recv().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(block);
        // The consumers are gone if the request has been stopped. The rest of the response is skipped then.
        while let Err(SendTimeoutError::Timeout(unsent)) = self.blocks.send_timeout(buf, STOP_CHECK_INTERVAL) {
            if self.ctx.err().is_some() {
                break;
            }
            buf = unsent;
        }
        Ok(())
    }
}

/// The receiving side of a queue of blocks.
struct BlockReceiver {
    blocks: Receiver<Vec<u8>>,
    free_buffers: Sender<Vec<u8>>,
    /// Disconnected when the search is finished. Slow nodes whose data isn't needed may still hold the queue.
    done: Receiver<()>,
}

impl BlockReceiver {
    /// Replaces `block` with the next one. Returns false after the last one.
    fn next(&self, block: &mut Vec<u8>) -> bool {
        let next = select_biased! {
            recv(self.blocks) -> next => next.ok(),
            recv(self.done) -> _ => self.blocks.try_recv().ok(),
        };
        let Some(next) = next else { return false };
        // The buffer isn't needed if there are enough of them.
        let _ = self.free_buffers.try_send(std::mem::replace(block, next));
        true
    }
}

/// A running search. Its nodes are told to stop when it is dropped.
struct BlockStream {
    receivers: Vec<BlockReceiver>,
    /// The result of the search, which is set before `done` is disconnected.
    outcome: Arc<Mutex<Option<Result<()>>>>,
    done: Receiver<()>,
    stop: StopGuard,
}

impl BlockStream {
    /// Waits for the end of the search and returns its result.
    fn wait(&self) -> Result<()> {
        // It is never sent to, so this returns when the sender is dropped.
        let _ = self.done.recv();
        let lost = || Err(anyhow!("the thread of the request has been terminated"));
        self.outcome.lock().take().unwrap_or_else(lost)
    }
}

impl StorageNodes {
    /// Starts the search for the blocks matching `sq`. Partial responses are denied.
    ///
    /// The blocks of a node go to a single one of the `consumers` queues, so they keep their order.
    fn stream_blocks(
        self: &Arc<Self>,
        ctx: &RequestContext,
        qt: &Tracer,
        sq: &SearchQuery,
        consumers: usize,
    ) -> Result<BlockStream> {
        let sq = resolve_tenants(sq).into_owned();
        let (ctx, stop) = ctx.with_stop();
        let (done_tx, done) = crossbeam_channel::bounded::<()>(0);
        let mut senders = Vec::new();
        let mut receivers = Vec::new();
        for _ in 0..consumers.max(1) {
            let (block_tx, blocks) = crossbeam_channel::bounded(QUEUE_SIZE);
            let (free_tx, free_buffers) = crossbeam_channel::bounded(QUEUE_SIZE);
            senders.push((block_tx, free_buffers));
            receivers.push(BlockReceiver { blocks, free_buffers: free_tx, done: done.clone() });
        }
        let outcome = Arc::<Mutex<Option<Result<()>>>>::default();
        let (nodes, qt, thread_outcome) = (Arc::clone(self), qt.clone(), Arc::clone(&outcome));
        let search = move || {
            // Dropped after everything else, also if the thread panics.
            let _done = done_tx;
            let request = nodes.request(&ctx, &qt, move |ctx, qt, i, node| {
                let (blocks, free_buffers) = senders[i % senders.len()].clone();
                let mut sender = BlockSender { blocks, free_buffers, ctx: ctx.clone() };
                search_tenants(ctx, qt, node, &sq, &mut sender, |_| {})
            });
            let result = request.collect(true, &PARTIAL_SEARCH_RESULTS, |()| {});
            let result = result.map(drop).context("cannot fetch query results from vmstorage nodes");
            *thread_outcome.lock() = Some(result);
        };
        threads::spawn(search).context("cannot start a thread for the search")?;
        Ok(BlockStream { receivers, outcome, done, stop })
    }

    /// The maximum number of workers of [`Self::export_blocks`].
    pub(super) fn max_export_workers() -> usize {
        cgroup::available_cpus().max(1)
    }

    /// Calls `f` for every block of the series matching `sq` from several threads.
    pub(super) fn export_blocks(
        self: &Arc<Self>,
        ctx: &RequestContext,
        qt: &Tracer,
        sq: &SearchQuery,
        f: &BlockFn,
    ) -> Result<()> {
        let qt = qt.new_child(format_args!("export blocks: {sq}"));
        let result = self.export_blocks_traced(ctx, &qt, sq, f);
        qt.done();
        result
    }

    fn export_blocks_traced(
        self: &Arc<Self>,
        ctx: &RequestContext,
        qt: &Tracer,
        sq: &SearchQuery,
        f: &BlockFn,
    ) -> Result<()> {
        ctx.check_before("starting data export")?;
        let workers = self.nodes.len().min(Self::max_export_workers());
        // The search may outlive this call after an error, so its trace is added only when it is finished.
        let search_qt = qt.new_orphan(format_args!("search for blocks"));
        let stream = self.stream_blocks(ctx, &search_qt, sq, workers)?;
        let (blocks_read, samples) = (AtomicU64::new(0), AtomicU64::new(0));
        let failure = Mutex::new(None);
        let run_worker = |id: usize| {
            let receiver = &stream.receivers[id];
            let (mut raw, mut name, mut block) = (Vec::new(), Vec::new(), Block::default());
            while failure.lock().is_none() && receiver.next(&mut raw) {
                let result = process_block(&raw, sq.is_multi_tenant, &mut name, &mut block, id, f);
                match result {
                    Ok(rows) => {
                        blocks_read.fetch_add(1, Ordering::Relaxed);
                        samples.fetch_add(rows as u64, Ordering::Relaxed);
                    }
                    Err(err) => {
                        failure.lock().get_or_insert(err);
                        stream.stop.stop();
                    }
                }
            }
        };
        thread::scope(|scope| {
            let run_worker = &run_worker;
            for id in 1..workers {
                let builder = thread::Builder::new().name("vmselect-export".to_owned());
                if let Err(err) = builder.spawn_scoped(scope, move || run_worker(id)) {
                    // Nobody would empty the queue.
                    failure.lock().get_or_insert(anyhow!(err).context("cannot start a thread for the export"));
                    stream.stop.stop();
                    break;
                }
            }
            run_worker(0);
        });
        let (blocks_read, samples) = (blocks_read.into_inner(), samples.into_inner());
        let result = match failure.into_inner() {
            Some(err) => Err(err),
            None => stream.wait().inspect(|()| {
                search_qt.done();
                qt.add_child(&search_qt);
            }),
        };
        let err = result.as_ref().err().map_or_else(|| "<nil>".to_owned(), |err| format!("{err:#}"));
        qt.printf(format_args!("export blocks={blocks_read}, samples={samples}, err={err}"));
        result.context("error occured during export")
    }

    /// Returns the marshaled blocks matching `sq` for another `vmselect`.
    pub(crate) fn raw_blocks(
        self: &Arc<Self>,
        ctx: &RequestContext,
        qt: &Tracer,
        sq: &SearchQuery,
    ) -> Result<RawBlocks> {
        let search_qt = qt.new_orphan(format_args!("search for blocks"));
        let stream = self.stream_blocks(ctx, &search_qt, sq, 1)?;
        Ok(RawBlocks { stream, qt: qt.clone(), search_qt })
    }
}

/// Passes a block to `f` and returns the number of its samples.
fn process_block(
    raw: &[u8],
    is_multi_tenant: bool,
    name: &mut Vec<u8>,
    block: &mut Block,
    worker_id: usize,
    f: &BlockFn,
) -> Result<usize> {
    let raw = RawBlock::parse(raw)?;
    let (tenant, short_name) = split_tenant(raw.metric_name).context("cannot unmarshal metricName")?;
    name.clear();
    name.extend_from_slice(short_name);
    if is_multi_tenant {
        // There is no need to add tenant labels if the export is for one tenant.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9016
        let (account_id, project_id) = tenant.ids();
        marshal_tenant_labels(name, &TenantToken { account_id, project_id });
    }
    block.unmarshal(raw.block)?;
    f(name, block, worker_id)?;
    Ok(raw.rows_count)
}

/// The blocks for another `vmselect`, which must unmarshal them.
pub(crate) struct RawBlocks {
    stream: BlockStream,
    qt: Tracer,
    search_qt: Tracer,
}

impl RawBlocks {
    /// Replaces `block` with the next one. Returns false after the last one.
    pub(crate) fn next(&mut self, block: &mut Vec<u8>) -> Result<bool> {
        if self.stream.receivers.iter().any(|receiver| receiver.next(block)) {
            return Ok(true);
        }
        self.stream.wait()?;
        self.search_qt.done();
        self.qt.add_child(&self.search_qt);
        Ok(false)
    }
}
