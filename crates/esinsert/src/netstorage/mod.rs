//! `app/vminsert/netstorage`: sending rows to the `vmstorage` nodes.
//!
//! Rows are distributed among the nodes by the hash of their names. Every node has a buffer, which its thread sends to the node and to
//! the next ones for replication. Rows of nodes which are unavailable or slow go to the other nodes.
mod ewma;
mod flags;
mod node;
mod reroute;
#[cfg(test)]
mod tests;

use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossbeam_channel::Sender;
use esm_http::netutil::normalize_addr;
use esm_http::writeconcurrencylimiter::get_max_concurrent_inserts;
use esm_rpc::consts::{MAX_INSERT_PACKET_SIZE_FOR_VMINSERT, MIN_INSERT_PACKET_SIZE_FOR_VMINSERT};
use esm_rpc::esinsertapi::{METRIC_METADATA_RPC_CALL, METRIC_ROWS_RPC_CALL, RpcCall};
use esm_runtime::gofmt::Quoted;
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::metrics::Set;
use esm_runtime::{fatalf, memory, metrics, panicf, throttled_warnf, warnf};
use esm_storage::storage::{MetricRowRef, metricsmetadata};
use esm_util::consistenthash::ConsistentHash;
use parking_lot::{Mutex, RwLock};
use xxhash_rust::xxh64::xxh64;

use self::flags::{DISABLE_REROUTING, DROP_SAMPLES_ON_OVERLOAD, REPLICATION_FACTOR};
use self::node::{NodeOptions, StorageNode};

/// The port of `vmstorage` for `vminsert`.
const DEFAULT_PORT: u16 = 8400;

/// Marshaled rows.
#[derive(Default)]
pub(crate) struct BufRows {
    pub(crate) buf: Vec<u8>,
    pub(crate) rows: usize,
}

impl BufRows {
    fn reset(&mut self) {
        self.buf.clear();
        self.rows = 0;
    }

    /// Adds the row written by `marshal` for the node `idx`. The rows before it are sent if the buffer gets too big.
    #[inline]
    pub(crate) fn add_row(
        &mut self,
        snb: &StorageNodesBucket,
        idx: usize,
        marshal: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        let start = self.buf.len();
        marshal(&mut self.buf)?;
        if self.buf.len() >= snb.max_buf_size_per_request && !self.make_room(snb, idx, start)? {
            return Ok(());
        }
        self.rows += 1;
        Ok(())
    }

    /// Sends the rows before `start`, and leaves the last one. Returns false if that row is too big for the node, so it is dropped.
    #[cold]
    fn make_room(&mut self, snb: &StorageNodesBucket, idx: usize, start: usize) -> Result<bool> {
        if self.buf.len() - start > snb.sns[idx].max_buf_size() {
            // Go panics here.
            warn_too_big_series();
            self.buf.truncate(start);
            return Ok(false);
        }
        if start > 0 {
            snb.push(idx, &self.buf[..start], self.rows)?;
            self.buf.drain(..start);
            self.rows = 0;
        }
        Ok(true)
    }
}

/// Logs a series which can't be sent, where Go would panic.
pub(crate) fn warn_too_big_series() {
    static THROTTLER: LazyLock<Arc<LogThrottler>> =
        LazyLock::new(|| with_throttler("vminsertTooBigSeries", Duration::from_secs(5)));
    throttled_warnf!(THROTTLER, "ignoring series whose labels are too big for sending them to vmstorage");
}

/// Splits the first row off marshaled rows, and returns the hash by which it is distributed together with the rest.
type RowHasher = fn(&[u8]) -> Result<(u64, &[u8])>;

fn hash_metric_row(src: &[u8]) -> Result<(u64, &[u8])> {
    let (row, tail) = MetricRowRef::unmarshal(src)?;
    Ok((xxh64(row.metric_name_raw, 0), tail))
}

fn hash_metadata_row(src: &[u8]) -> Result<(u64, &[u8])> {
    let (row, tail) = metricsmetadata::Row::unmarshal(src)?;
    Ok((xxh64(&row.metric_family_name, 0), tail))
}

/// The clients of all the nodes for one type of rows.
pub(crate) struct StorageNodesBucket {
    ms: Arc<Set>,
    /// Selects a node by the hash of a row.
    nodes_hash: ConsistentHash,
    pub(crate) sns: Vec<Arc<StorageNode>>,
    row_hasher: RowHasher,
    /// The limit on the size of the buffer per node in a request.
    max_buf_size_per_request: usize,
    enable_slowness_rerouting: bool,
    /// Dropping it stops the nodes.
    stop: Mutex<Option<Sender<()>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl StorageNodesBucket {
    /// Returns the index of the node for a row which is distributed by the hash of `key`.
    ///
    /// Unavailable nodes aren't excluded, so that rerouted rows are accounted for in [`Self::push`].
    #[inline]
    pub(crate) fn node_idx(&self, key: &[u8]) -> usize {
        // Fast path - only a single storage node.
        if self.sns.len() == 1 { 0 } else { self.nodes_hash.get_node_idx(xxh64(key, 0), &[]) }
    }

    /// Sends the buffers of a request, one per node, and empties them. Returns the first error.
    pub(crate) fn flush_bufs(&self, bufs: &mut [BufRows]) -> Result<()> {
        let mut result = Ok(());
        for (idx, br) in bufs.iter_mut().enumerate() {
            if !br.buf.is_empty() {
                let pushed = self.push(idx, &br.buf, br.rows);
                br.reset();
                result = result.and(pushed);
            }
        }
        result
    }
}

/// The limit on waiting in [`flush_to_storage_nodes`], which matters if nodes are unavailable.
const MAX_FLUSH_WAIT: Duration = Duration::from_secs(1);

/// Sends the buffered samples to the nodes without waiting for the next periodic flush, and waits until the nodes have them.
pub(crate) fn flush_to_storage_nodes() {
    storage_nodes().flush_and_wait(MAX_FLUSH_WAIT);
}

static STORAGE_NODES: RwLock<Option<Arc<StorageNodesBucket>>> = RwLock::new(None);
static METADATA_STORAGE_NODES: RwLock<Option<Arc<StorageNodesBucket>>> = RwLock::new(None);

fn get(nodes: &RwLock<Option<Arc<StorageNodesBucket>>>) -> Arc<StorageNodesBucket> {
    match &*nodes.read() {
        Some(snb) => Arc::clone(snb),
        None => panicf!("BUG: netstorage isn't initialized"),
    }
}

/// The nodes for samples.
pub(crate) fn storage_nodes() -> Arc<StorageNodesBucket> {
    get(&STORAGE_NODES)
}

/// The nodes for metadata.
pub(crate) fn metadata_storage_nodes() -> Arc<StorageNodesBucket> {
    get(&METADATA_STORAGE_NODES)
}

/// Returns whether rows of slow nodes may go to other nodes.
fn is_slowness_rerouting_enabled(replication_factor: i64, disable_rerouting: bool) -> bool {
    if replication_factor > 1 {
        if !disable_rerouting {
            warnf!(
                "disabling slowness rerouting (controlled by -disableRerouting) because replicationFactor={} > 1; \
                 slowness rerouting is incompatible with replication and may cause data inconsistencies or even loss",
                replication_factor
            );
        }
        return false;
    }
    !disable_rerouting
}

/// Initializes the connections to the `vmstorage` nodes at `addrs`.
///
/// `hash_seed` is used for changing the distribution of input time series among `addrs`.
///
/// Call [`must_stop`] when the connections are no longer needed.
pub(crate) fn init(addrs: &[String], hash_seed: u64) {
    let enable_slowness_rerouting = is_slowness_rerouting_enabled(*REPLICATION_FACTOR.get(), *DISABLE_REROUTING.get());
    let init =
        |rpc_call, row_hasher| init_storage_nodes(addrs, rpc_call, row_hasher, hash_seed, enable_slowness_rerouting);
    *STORAGE_NODES.write() = Some(init(METRIC_ROWS_RPC_CALL, hash_metric_row));
    *METADATA_STORAGE_NODES.write() = Some(init(METRIC_METADATA_RPC_CALL, hash_metadata_row));
}

/// Stops sending data after the buffered rows are sent. There must be no other users of the package anymore.
pub(crate) fn must_stop() {
    storage_nodes().must_stop();
    metadata_storage_nodes().must_stop();
}

fn init_storage_nodes(
    unsorted_addrs: &[String],
    rpc_call: RpcCall,
    row_hasher: RowHasher,
    hash_seed: u64,
    enable_slowness_rerouting: bool,
) -> Arc<StorageNodesBucket> {
    if unsorted_addrs.is_empty() {
        panicf!("BUG: addrs must be non-empty");
    }
    let mut addrs = unsorted_addrs.to_vec();
    addrs.sort();

    let ms = Arc::new(Set::new());
    // The nodes are hashed by the addresses as configured, without the default port.
    let nodes_hash = ConsistentHash::new(&addrs, hash_seed);
    let (stop_tx, stop) = crossbeam_channel::bounded(0);
    let max_buf_size = get_max_buf_size_per_storage_node(memory::allowed(), addrs.len());
    let options = NodeOptions {
        rpc_call,
        drop_rows_on_overload: rpc_call.name == METRIC_ROWS_RPC_CALL.name && *DROP_SAMPLES_ON_OVERLOAD.get(),
        max_buf_size,
        stop,
    };
    let sns: Vec<_> = addrs
        .iter()
        .map(|addr| {
            let addr = normalize_addr(addr, DEFAULT_PORT)
                .unwrap_or_else(|e| fatalf!("cannot normalize -storageNode={}: {:#}", Quoted(addr), e));
            StorageNode::new(&ms, &addr, options.clone())
        })
        .collect();
    // The limit is positive if anything can be inserted at all.
    let concurrency = usize::try_from(get_max_concurrent_inserts()).unwrap_or(0).max(1);
    let max_buf_size_per_request =
        get_max_buf_size_per_insert_ctx_storage_node(memory::allowed(), concurrency, sns.len());
    metrics::register_set(&ms);

    let snb = Arc::new(StorageNodesBucket {
        ms,
        nodes_hash,
        sns,
        row_hasher,
        // The buffer of a request must fit the buffer of the node. Go doesn't check this, and fails with -maxConcurrentInserts=1.
        max_buf_size_per_request: max_buf_size_per_request.min(max_buf_size),
        enable_slowness_rerouting,
        stop: Mutex::new(Some(stop_tx)),
        threads: Mutex::default(),
    });
    snb.start();
    snb
}

impl StorageNodesBucket {
    fn flush_and_wait(&self, max_wait: Duration) {
        let deadline = Instant::now() + max_wait;
        let targets: Vec<u64> = self.sns.iter().map(|sn| sn.start_flush()).collect();
        for (sn, target) in self.sns.iter().zip(targets) {
            sn.wait_sent(target, deadline);
        }
    }

    fn start(self: &Arc<Self>) {
        let mut threads = self.threads.lock();
        let mut spawn = |name: &str, f: Box<dyn FnOnce() + Send>| match std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(f)
        {
            Ok(thread) => threads.push(thread),
            Err(e) => fatalf!("cannot start a thread for sending data to vmstorage: {}", e),
        };
        for (idx, sn) in self.sns.iter().enumerate() {
            let snb = Arc::clone(self);
            spawn("vmstorage-send", Box::new(move || snb.run(idx)));
            let sn = Arc::clone(sn);
            spawn("vmstorage-ro", Box::new(move || sn.read_only_checker()));
        }
    }

    fn must_stop(&self) {
        self.stop.lock().take();
        for sn in &self.sns {
            sn.notify();
        }
        for thread in std::mem::take(&mut *self.threads.lock()) {
            // A panic in the thread has already been reported by the panic hook.
            let _ = thread.join();
        }
        metrics::unregister_set(&self.ms, true);
    }
}

fn clamp_buf_size(size: usize) -> usize {
    size.clamp(MIN_INSERT_PACKET_SIZE_FOR_VMINSERT, MAX_INSERT_PACKET_SIZE_FOR_VMINSERT)
}

/// Calculates the limit on the size of the buffer per node in a request:
/// 1. 25% of the total available memory.
/// 2. Divided by the limit on concurrent insert requests.
/// 3. Every request may hold a buffer per node.
/// 4. In the range [1MB, 30MB]. Usually the lower limit isn't reached, so it should be safe enough.
fn get_max_buf_size_per_insert_ctx_storage_node(mem: usize, concurrency: usize, netstorage_count: usize) -> usize {
    clamp_buf_size(mem / 4 / concurrency / netstorage_count)
}

/// Calculates the limit on the size of the buffer of a node:
/// 1. 25% of the total available memory.
/// 2. Divided by the number of nodes.
/// 3. Every node has two buffers, for data and metadata.
/// 4. In the range [1MB, 30MB]. Usually the lower limit isn't reached, so it should be safe enough.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10725#issuecomment-4282256709>
fn get_max_buf_size_per_storage_node(mem: usize, netstorage_count: usize) -> usize {
    clamp_buf_size(mem / 4 / netstorage_count / 2)
}
