//! The queue in memory in front of the files.
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;

use esm_fs::fs;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::get_or_create_gauge;
use esm_runtime::{infof, panicf};
use esm_util::fasttime;
use parking_lot::{Condvar, Mutex};

use super::queue::Queue;

/// The options of [`FastQueue::must_open`].
#[derive(Clone, Debug, Default)]
pub struct OpenFastQueueOpts {
    /// The number of blocks to hold in memory before falling back to files.
    pub max_inmemory_blocks: usize,
    /// Limits the size of the queue in files, 0 means no limit. The oldest data is dropped when the
    /// queue reaches this size.
    pub max_pending_bytes: i64,
    /// Reject the blocks which don't fit in memory instead of writing them to files. The blocks in
    /// memory are still stored on disk during graceful shutdown.
    pub is_pq_disabled: bool,
    /// Write blocks to memory even if there are blocks in files. This is useful when the order of
    /// blocks doesn't matter and getting the most recent data as fast as possible is more important.
    pub prioritize_inmemory_data: bool,
}

struct State {
    /// The queue in files.
    pq: Queue,
    /// The queue in memory, which holds up to `max_inmemory_blocks`.
    blocks: VecDeque<Vec<u8>>,
    pending_inmemory_bytes: u64,
    last_inmemory_block_read_time: u64,
    /// When the readers must stop, in Unix seconds; 0 if they needn't.
    stop_deadline: u64,
}

/// A queue which prefers passing blocks through memory. It falls back to files when the readers
/// don't catch up with the writers.
pub struct FastQueue {
    opts: OpenFastQueueOpts,
    state: Arc<Mutex<State>>,
    /// Notifies blocked readers about new data and about the stop.
    cond: Condvar,
}

impl State {
    fn is_past_stop_deadline(&self) -> bool {
        self.stop_deadline > 0 && fasttime::unix_timestamp() > self.stop_deadline
    }

    /// Appends the next block in memory to `dst`. Returns false if there is none.
    fn read_inmemory_block(&mut self, dst: &mut Vec<u8>) -> bool {
        let Some(block) = self.blocks.pop_front() else { return false };
        self.pending_inmemory_bytes -= block.len() as u64;
        self.last_inmemory_block_read_time = fasttime::unix_timestamp();
        if dst.is_empty() {
            *dst = block;
        } else {
            dst.extend_from_slice(&block);
        }
        true
    }
}

impl FastQueue {
    /// Opens the queue at `path`; `name` is the label of its metrics.
    pub fn must_open(path: &Path, name: &str, opts: OpenFastQueueOpts) -> Self {
        let pq = Queue::must_open(path, name, opts.max_pending_bytes);
        let pending_bytes = pq.get_pending_bytes();
        let state = Arc::new(Mutex::new(State {
            pq,
            blocks: VecDeque::new(),
            pending_inmemory_bytes: 0,
            last_inmemory_block_read_time: fasttime::unix_timestamp(),
            stop_deadline: 0,
        }));

        let labels = format!("{{path={}, name={}}}", Quoted(&path.to_string_lossy()), Quoted(name));
        let s = Arc::clone(&state);
        get_or_create_gauge(&format!("vm_persistentqueue_bytes_pending{labels}"), move || {
            s.lock().pq.get_pending_bytes() as f64
        });
        let (s, dir, max_pending_bytes) = (Arc::clone(&state), path.to_owned(), opts.max_pending_bytes);
        get_or_create_gauge(&format!("vm_persistentqueue_free_disk_space_bytes{labels}"), move || {
            let free = fs::must_get_free_space(&dir) as f64;
            if max_pending_bytes == 0 {
                return free;
            }
            free.min(max_pending_bytes as f64 - s.lock().pq.get_pending_bytes() as f64)
        });

        infof!(
            "opened fast queue at {:?} with maxInmemoryBlocks={}, it contains {} pending bytes, persistence is {}",
            path,
            opts.max_inmemory_blocks,
            pending_bytes,
            if opts.is_pq_disabled { "disabled" } else { "enabled" }
        );
        Self { opts, state, cond: Condvar::new() }
    }

    /// Whether blocks which don't fit in memory are rejected.
    pub fn is_persistent_queue_disabled(&self) -> bool {
        self.opts.is_pq_disabled
    }

    /// Whether [`FastQueue::try_write_block`] would fail.
    pub fn is_write_blocked(&self) -> bool {
        if !self.opts.is_pq_disabled {
            return false;
        }
        let s = self.state.lock();
        self.is_full(&s) || (s.pq.get_pending_bytes() > 0 && !self.opts.prioritize_inmemory_data)
    }

    fn is_full(&self, s: &State) -> bool {
        s.blocks.len() >= self.opts.max_inmemory_blocks
    }

    /// Makes the readers return once the queue is empty, or after 5 seconds.
    pub fn unblock_all_readers(&self) {
        // The time is needed for sending Prometheus stale markers.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1526
        self.state.lock().stop_deadline = fasttime::unix_timestamp() + 5;
        self.cond.notify_all();
    }

    /// Stores the blocks in memory to files and closes the queue. There must be no writers during
    /// and after the call.
    pub fn must_close(&self) {
        self.unblock_all_readers();
        let mut s = self.state.lock();
        self.flush_inmemory_blocks_to_file(&mut s);
        s.pq.must_close();
        infof!("closed fast persistent queue at {:?}", s.pq.dir());
    }

    fn flush_inmemory_blocks_to_file_if_needed(&self, s: &mut State) {
        if s.blocks.is_empty() || self.opts.is_pq_disabled {
            return;
        }
        if fasttime::unix_timestamp() < s.last_inmemory_block_read_time + 5 {
            return;
        }
        self.flush_inmemory_blocks_to_file(s);
    }

    fn flush_inmemory_blocks_to_file(&self, s: &mut State) {
        let mut buf = Vec::new();
        while s.read_inmemory_block(&mut buf) {
            s.pq.must_write_block(&buf);
            buf.clear();
        }
        // Let the blocked readers proceed with the files.
        self.cond.notify_all();
    }

    /// Returns the number of bytes in the queue.
    pub fn get_pending_bytes(&self) -> u64 {
        let s = self.state.lock();
        s.pending_inmemory_bytes + s.pq.get_pending_bytes()
    }

    /// Returns the number of blocks in memory.
    pub fn get_inmemory_queue_len(&self) -> usize {
        self.state.lock().blocks.len()
    }

    /// Writes `block` even if persistence is disabled. This allows saving the blocks in memory
    /// during graceful shutdown.
    pub fn must_write_block_ignore_disabled_pq(&self, block: &[u8]) {
        if !self.write_block(block, true) {
            panicf!("BUG: tryWriteBlock must always write data even if persistence is disabled");
        }
    }

    /// Writes `block`. Returns false if the queue in memory is full and persistence is disabled.
    pub fn try_write_block(&self, block: &[u8]) -> bool {
        self.write_block(block, false)
    }

    fn write_block(&self, block: &[u8], ignore_disabled_pq: bool) -> bool {
        let mut guard = self.state.lock();
        let s = &mut *guard;
        let is_pq_write_allowed = !self.opts.is_pq_disabled || ignore_disabled_pq;
        if !is_pq_write_allowed && s.pq.get_pending_bytes() > 0 {
            // The files must be drained before the memory can be used. They can be non-empty after a
            // restart, if the blocks in memory couldn't be sent during shutdown.
            return false;
        }
        if !self.opts.prioritize_inmemory_data {
            self.flush_inmemory_blocks_to_file_if_needed(s);
            let n = s.pq.get_pending_bytes();
            if n > 0 {
                // The files aren't drained yet, so the memory cannot be used.
                if !s.blocks.is_empty() {
                    panicf!(
                        "BUG: the in-memory queue must be empty when the file-based queue is non-empty; it contains {} pending bytes",
                        n
                    );
                }
                s.pq.must_write_block(block);
                return true;
            }
        }
        if self.is_full(s) {
            if !is_pq_write_allowed {
                return false;
            }
            self.flush_inmemory_blocks_to_file(s);
            s.pq.must_write_block(block);
            return true;
        }
        s.blocks.push_back(block.to_vec());
        s.pending_inmemory_bytes += block.len() as u64;
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/484
        self.cond.notify_one();
        true
    }

    /// Appends the next block to `dst`, first from files, then from memory. It waits for a block;
    /// returns false if the queue is stopped.
    pub fn must_read_block(&self, dst: &mut Vec<u8>) -> bool {
        let mut s = self.state.lock();
        loop {
            if s.is_past_stop_deadline() {
                return false;
            }
            if s.pq.must_read_block_nonblocking(dst) || s.read_inmemory_block(dst) {
                return true;
            }
            if s.stop_deadline > 0 {
                return false;
            }
            s.pq.reset_if_empty();
            self.cond.wait(&mut s);
        }
    }

    /// Appends the next block in memory to `dst`. It waits for a block; returns false if the queue
    /// is stopped.
    pub fn must_read_inmemory_block_blocking(&self, dst: &mut Vec<u8>) -> bool {
        let mut s = self.state.lock();
        loop {
            if s.is_past_stop_deadline() {
                return false;
            }
            if s.read_inmemory_block(dst) {
                return true;
            }
            if s.stop_deadline > 0 {
                return false;
            }
            self.cond.wait(&mut s);
        }
    }

    /// Appends the next block in memory to `dst`. Returns false if there is none.
    pub fn must_read_inmemory_block(&self, dst: &mut Vec<u8>) -> bool {
        self.state.lock().read_inmemory_block(dst)
    }

    /// Returns the name of the directory of the queue.
    pub fn dirname(&self) -> String {
        let s = self.state.lock();
        s.pq.dir().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}
