//! Recently added items, which aren't searchable yet.
use std::cell::Cell;
use std::iter::Peekable;

use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

use esm_runtime::logger::{self, LogThrottler};
use esm_runtime::{cgroup, clock, throttled_errorf};
use esm_util::atomicutil::CachePadded;
use parking_lot::{Mutex, MutexGuard};

use super::encoding::{InmemoryBlock, MAX_INMEMORY_BLOCK_SIZE};
use super::part_wrapper::deadline_after;

/// The interval for flushing the recently added items to parts, so they become visible to search.
pub(super) const PENDING_ITEMS_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

pub(super) static TOO_LONG_ITEMS_TOTAL: AtomicU64 = AtomicU64::new(0);

static TOO_LONG_ITEM_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| logger::with_throttler("tooLongItem", Duration::from_secs(5)));

/// Limits for the raw items of a table.
#[derive(Clone, Copy, Debug)]
pub(super) struct RawItemsConfig {
    pub(super) shards: usize,
    pub(super) max_blocks_per_shard: usize,
}

impl Default for RawItemsConfig {
    /// Go uses up to 16 shards per CPU with 256 blocks each and picks shards in a round-robin manner,
    /// so the items of a second are spread over many mostly empty blocks, and up to 16 MiB per CPU may be pending.
    ///
    /// Here a thread sticks to its shard while it is free, so a shard per CPU is enough.
    fn default() -> Self {
        Self { shards: cgroup::available_cpus(), max_blocks_per_shard: 64 }
    }
}

/// Blocks of items waiting for the flush.
struct Pending {
    /// When the blocks must be flushed on the monotonic clock; `i64::MAX` if there are no blocks.
    flush_deadline: AtomicI64,
    blocks: Mutex<Vec<InmemoryBlock>>,
}

impl Default for Pending {
    fn default() -> Self {
        Self { flush_deadline: AtomicI64::new(i64::MAX), blocks: Mutex::default() }
    }
}

impl Pending {
    fn is_due(&self, now: i64) -> bool {
        self.flush_deadline.load(Ordering::Relaxed) <= now
    }

    fn start_deadline(&self) {
        self.flush_deadline.store(deadline_after(PENDING_ITEMS_FLUSH_INTERVAL), Ordering::Relaxed);
    }

    /// Takes the blocks out of the locked `blocks`.
    fn take(&self, blocks: &mut Vec<InmemoryBlock>) -> Vec<InmemoryBlock> {
        self.flush_deadline.store(i64::MAX, Ordering::Relaxed);
        std::mem::take(blocks)
    }

    fn append_due(&self, dst: &mut Vec<InmemoryBlock>, now: i64, is_final: bool) {
        if is_final || self.is_due(now) {
            dst.append(&mut self.take(&mut self.blocks.lock()));
        }
    }
}

/// Accumulates raw items in sharded blocks.
///
/// Full shards move their blocks to `full`, from where they are flushed together. Memory is allocated on demand.
pub(super) struct RawItems {
    config: RawItemsConfig,
    shards: OnceLock<Box<[CachePadded<Pending>]>>,
    full: Pending,
}

impl RawItems {
    pub(super) fn new(config: RawItemsConfig) -> Self {
        Self { config, shards: OnceLock::new(), full: Pending::default() }
    }

    fn shards(&self) -> &[CachePadded<Pending>] {
        self.shards.get().map_or(&[], |shards| shards)
    }

    pub(super) fn len(&self) -> usize {
        let blocks_len = |blocks: &[InmemoryBlock]| blocks.iter().map(|ib| ib.items.len()).sum::<usize>();
        self.shards().iter().map(|shard| blocks_len(&shard.blocks.lock())).sum()
    }

    /// Whether [`Self::take_blocks`] has something to return.
    pub(super) fn has_due_blocks(&self, now: i64) -> bool {
        self.full.is_due(now) || self.shards().iter().any(|shard| shard.is_due(now))
    }

    /// Returns the blocks which must be flushed now, or all the blocks if `is_final`.
    pub(super) fn take_blocks(&self, is_final: bool) -> Vec<InmemoryBlock> {
        let now = clock::monotonic_nanos();
        let mut dst = Vec::new();
        self.full.append_due(&mut dst, now, is_final);
        for shard in self.shards() {
            shard.append_due(&mut dst, now, is_final);
        }
        dst
    }

    /// Adds `items` and returns their number and total size.
    ///
    /// Calls `flush` with the accumulated blocks if there are too many of them.
    pub(super) fn add_items<'a>(
        &self,
        items: impl Iterator<Item = &'a [u8]>,
        flush: impl Fn(Vec<InmemoryBlock>),
    ) -> (u64, u64) {
        let shards =
            self.shards.get_or_init(|| (0..self.config.shards.max(1)).map(|_| CachePadded::default()).collect());
        let (mut count, mut size) = (0, 0);
        let mut items = items
            .inspect(|item| {
                count += 1;
                size += item.len() as u64;
            })
            .peekable();
        while items.peek().is_some() {
            let (shard, mut blocks) = lock_shard(shards);
            let full_blocks = self.add_items_to_shard(shard, &mut blocks, &mut items);
            drop(blocks);
            if let Some(blocks) = self.add_full_blocks(full_blocks) {
                flush(blocks);
            }
        }
        drop(items);
        (count, size)
    }

    /// Consumes `items` until the shard becomes full. Then returns the blocks of the shard.
    fn add_items_to_shard<'a>(
        &self,
        shard: &Pending,
        blocks: &mut Vec<InmemoryBlock>,
        items: &mut Peekable<impl Iterator<Item = &'a [u8]>>,
    ) -> Vec<InmemoryBlock> {
        while let Some(&item) = items.peek() {
            if blocks.last_mut().is_some_and(|ib| ib.add(item)) {
                items.next();
                continue;
            }
            if item.len() > MAX_INMEMORY_BLOCK_SIZE {
                log_too_long_item(item);
                items.next();
                continue;
            }
            if blocks.len() >= self.config.max_blocks_per_shard {
                return shard.take(blocks);
            }
            if blocks.is_empty() {
                shard.start_deadline();
            }
            blocks.push(InmemoryBlock::default());
        }
        Vec::new()
    }

    /// Returns all the full blocks if it is time to flush them.
    fn add_full_blocks(&self, mut blocks: Vec<InmemoryBlock>) -> Option<Vec<InmemoryBlock>> {
        if blocks.is_empty() {
            return None;
        }
        let mut full = self.full.blocks.lock();
        if full.is_empty() {
            self.full.start_deadline();
        }
        full.append(&mut blocks);
        let max_blocks = self.config.max_blocks_per_shard * cgroup::available_cpus();
        (full.len() >= max_blocks).then(|| self.full.take(&mut full))
    }
}

fn log_too_long_item(item: &[u8]) {
    TOO_LONG_ITEMS_TOTAL.fetch_add(1, Ordering::Relaxed);
    let prefix = &item[..item.len().min(128)];
    throttled_errorf!(
        TOO_LONG_ITEM_LOGGER,
        "skipping adding too long item to indexdb: len(item)={}; it shouldn't exceed {} bytes; item prefix=\"{}\"",
        item.len(),
        MAX_INMEMORY_BLOCK_SIZE,
        prefix.escape_ascii()
    );
}

/// Locks the shard of the current thread, or the next free one if it is busy.
fn lock_shard(shards: &[CachePadded<Pending>]) -> (&Pending, MutexGuard<'_, Vec<InmemoryBlock>>) {
    static NEXT_THREAD: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static THREAD: Cell<usize> = Cell::new(NEXT_THREAD.fetch_add(1, Ordering::Relaxed));
    }
    let home = THREAD.get() % shards.len();
    let (tail, head) = shards.split_at(home);
    for shard in head.iter().chain(tail) {
        if let Some(blocks) = shard.blocks.try_lock() {
            return (shard, blocks);
        }
    }
    (&shards[home], shards[home].blocks.lock())
}
