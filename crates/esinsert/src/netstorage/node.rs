//! `storageNode`: the client of a `vmstorage` node.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError, select};
use esm_http::handshake::{self, BufferedConn, Conn};
use esm_http::netutil::TcpDialer;
use esm_rpc::esinsertapi::{
    METRIC_ROWS_RPC_CALL, RpcCall, RpcNotSupportedError, send_rpc_request_to_conn, send_to_conn,
};
use esm_runtime::gofmt::Quoted;
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::metrics::{Counter, FloatCounter, Set};
use esm_runtime::{clock, counter, errorf, infof, throttled_warnf, warnf};
use esm_storage::storage::ReadOnlyError;
use esm_util::fasttime;
use esm_util::timeutil::add_jitter_to_duration;
use parking_lot::{Condvar, Mutex};

use super::ewma::VariableEwma;
use super::flags::{
    DISABLE_COMPRESSION, REPLICATION_FACTOR, VMSTORAGE_DIAL_TIMEOUT, VMSTORAGE_USER_TIMEOUT, compress_level,
};
use super::{BufRows, StorageNodesBucket};

/// A node which doesn't support the RPC isn't dialed again for this long.
const UNSUPPORTED_RPC_RETRY_SECONDS: u64 = 120;
/// Buffered rows are sent this often.
const FLUSH_INTERVAL: Duration = Duration::from_millis(200);
const READ_ONLY_CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// The memory of a mostly empty buffer is released after this time.
const BUF_SHRINK_SECONDS: u64 = 10;
const LOG_INTERVAL: Duration = Duration::from_secs(5);

counter!(ROWS_INCOMPLETELY_REPLICATED, r#"vm_rpc_rows_incompletely_replicated_total{name="vminsert"}"#);

static CANNOT_REPLICATE_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("cannotReplicateDataBecauseNoStorageNodes", LOG_INTERVAL));
static INCOMPLETE_REPLICATION_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("incompleteReplication", LOG_INTERVAL));
static CANNOT_SEND_BUFS_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("cannotSendBufRows", LOG_INTERVAL));

/// Ticks periodically. Missed ticks are skipped.
struct Ticker {
    next: i64,
    period: i64,
}

impl Ticker {
    fn new(period: Duration) -> Self {
        let period = i64::try_from(add_jitter_to_duration(period).as_nanos()).unwrap_or(i64::MAX);
        Self { next: clock::monotonic_nanos().saturating_add(period), period }
    }

    fn left(&self) -> Duration {
        Duration::from_nanos(u64::try_from(self.next - clock::monotonic_nanos()).unwrap_or(0))
    }

    /// Waits for the next tick. Returns false if `stop` is closed.
    fn wait(&mut self, stop: &Receiver<()>) -> bool {
        if !wait_unless_stopped(stop, self.left()) {
            return false;
        }
        self.advance();
        true
    }

    /// Like [`Self::wait`], but a message to `wake` ends the waiting early.
    fn wait_or_wake(&mut self, stop: &Receiver<()>, wake: &Receiver<()>) -> bool {
        select! {
            recv(stop) -> _ => return false,
            recv(wake) -> _ => {}
            default(self.left()) => self.advance(),
        }
        true
    }

    fn advance(&mut self) {
        self.next = self.next.saturating_add(self.period).max(clock::monotonic_nanos());
    }
}

/// Returns false if `stop` is closed.
pub(super) fn wait_unless_stopped(stop: &Receiver<()>, d: Duration) -> bool {
    stop.recv_timeout(d) == Err(RecvTimeoutError::Timeout)
}

/// What is common for all the nodes of a bucket.
#[derive(Clone)]
pub(super) struct NodeOptions {
    /// The RPC which accepts the rows.
    pub(super) rpc_call: RpcCall,
    /// Whether to drop rows if the node is overloaded.
    pub(super) drop_rows_on_overload: bool,
    /// The limit on the size of the buffer.
    pub(super) max_buf_size: usize,
    /// It is closed when the nodes must stop.
    pub(super) stop: Receiver<()>,
}

pub(super) struct NodeMetrics {
    dial_errors: Arc<Counter>,
    handshake_errors: Arc<Counter>,
    connection_errors: Arc<Counter>,
    /// The rows pushed to the node by requests.
    pub(super) rows_pushed: Arc<Counter>,
    rows_sent: Arc<Counter>,
    pub(super) rows_dropped_on_overload: Arc<Counter>,
    /// The rows which went to other nodes, since this one was unhealthy.
    pub(super) rows_rerouted_from_here: Arc<Counter>,
    /// The rows which came from other nodes, since these were unhealthy.
    pub(super) rows_rerouted_to_here: Arc<Counter>,
    /// It is useful for determining the saturation of the link to the node.
    send_duration_seconds: Arc<FloatCounter>,
    rows_dropped_on_unsupported_rpc: Arc<Counter>,
}

fn metric_name(metric: &str, addr: &str, rpc_name: &str) -> String {
    format!("{metric}{{name=\"vminsert\", addr={}, rpc_call=\"{rpc_name}\"}}", Quoted(addr))
}

impl NodeMetrics {
    fn new(ms: &Set, addr: &str, rpc_name: &str) -> Self {
        let c = |metric: &str| ms.new_counter(&metric_name(metric, addr, rpc_name));
        Self {
            dial_errors: c("vm_rpc_dial_errors_total"),
            handshake_errors: c("vm_rpc_handshake_errors_total"),
            connection_errors: c("vm_rpc_connection_errors_total"),
            rows_pushed: c("vm_rpc_rows_pushed_total"),
            rows_sent: c("vm_rpc_rows_sent_total"),
            rows_dropped_on_overload: c("vm_rpc_rows_dropped_on_overload_total"),
            rows_rerouted_from_here: c("vm_rpc_rows_rerouted_from_here_total"),
            rows_rerouted_to_here: c("vm_rpc_rows_rerouted_to_here_total"),
            send_duration_seconds: ms.new_float_counter(&metric_name(
                "vm_rpc_send_duration_seconds_total",
                addr,
                rpc_name,
            )),
            rows_dropped_on_unsupported_rpc: c("vm_rpc_rows_dropped_on_unsupported_rpc"),
        }
    }
}

struct ConnState {
    /// The single connection to the node for data transfer.
    bc: Option<BufferedConn>,
    /// Whether the last attempt to dial failed. Only the first error is logged.
    has_dial_error: bool,
    last_send_time: i64,
}

/// Sends data to a `vmstorage` node.
pub(crate) struct StorageNode {
    dialer: TcpDialer,
    pub(super) options: NodeOptions,
    /// The node isn't dialed until this Unix time if it doesn't support the version of the RPC. Zero means no limit.
    rpc_not_supported_deadline: AtomicU64,
    /// The node is temporarily unhealthy. Its rows go to the healthy nodes.
    is_broken: AtomicBool,
    /// The node doesn't accept data. Its rows go to the other nodes.
    is_read_only: AtomicBool,
    /// The rows to send to the node.
    pub(super) br: Mutex<BufRows>,
    /// It is notified when there is free space in [`Self::br`], or the state of the node changes.
    pub(super) br_cond: Condvar,
    /// Makes the thread of the node send [`Self::br`] without waiting for the next flush.
    wake: (Sender<()>, Receiver<()>),
    /// How many times the thread of the node took [`Self::br`]. It changes under the lock of `br`.
    taken_bufs: AtomicU64,
    /// How many of the taken buffers were sent.
    sent_bufs: AtomicU64,
    conn: Mutex<ConnState>,
    pub(super) metrics: NodeMetrics,
    /// The moving average of the share of time spent on sending, which shows slow nodes.
    pub(super) avg_saturation: Mutex<VariableEwma>,
}

impl StorageNode {
    /// Creates a client for the node at `addr`, which registers its metrics at `ms`. It isn't connected yet.
    pub(super) fn new(ms: &Set, addr: &str, options: NodeOptions) -> Arc<Self> {
        let rpc_name = options.rpc_call.name;
        let dialer_name = format!("vminsert_{rpc_name}");
        let (dial_timeout, user_timeout) = (*VMSTORAGE_DIAL_TIMEOUT.get(), *VMSTORAGE_USER_TIMEOUT.get());
        let is_for_samples = rpc_name == METRIC_ROWS_RPC_CALL.name;
        let sn = Arc::new(Self {
            dialer: TcpDialer::new(ms, &dialer_name, addr, dial_timeout, user_timeout),
            options,
            rpc_not_supported_deadline: AtomicU64::new(0),
            is_broken: AtomicBool::new(false),
            is_read_only: AtomicBool::new(false),
            br: Mutex::default(),
            br_cond: Condvar::new(),
            wake: crossbeam_channel::bounded(1),
            taken_bufs: AtomicU64::new(0),
            sent_bufs: AtomicU64::new(0),
            conn: Mutex::new(ConnState { bc: None, has_dial_error: false, last_send_time: clock::monotonic_nanos() }),
            metrics: NodeMetrics::new(ms, addr, rpc_name),
            avg_saturation: Mutex::new(VariableEwma::new(180.0)),
        });
        let gauge = |metric: &str, f: fn(&Self) -> f64| {
            let sn = Arc::clone(&sn);
            ms.new_gauge(&metric_name(metric, addr, rpc_name), move || f(&sn));
        };
        gauge("vm_rpc_rows_pending", |sn| sn.br.lock().rows as f64);
        gauge("vm_rpc_buf_pending_bytes", |sn| sn.br.lock().buf.len() as f64);
        // The health is the same for both types of rows.
        if is_for_samples {
            gauge("vm_rpc_vmstorage_is_reachable", |sn| f64::from(u8::from(!sn.is_broken.load(Ordering::SeqCst))));
            gauge("vm_rpc_vmstorage_is_read_only", |sn| f64::from(u8::from(sn.is_read_only())));
        }
        sn
    }

    pub(super) fn max_buf_size(&self) -> usize {
        self.options.max_buf_size
    }

    pub(super) fn addr(&self) -> &str {
        self.dialer.addr()
    }

    pub(super) fn is_ready(&self) -> bool {
        !self.is_broken.load(Ordering::SeqCst) && !self.is_read_only()
    }

    pub(super) fn is_read_only(&self) -> bool {
        self.is_read_only.load(Ordering::SeqCst)
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.options.stop.try_recv() == Err(TryRecvError::Disconnected)
    }

    fn set_broken(&self, is_broken: bool) {
        self.is_broken.store(is_broken, Ordering::SeqCst);
        self.notify();
    }

    fn set_read_only(&self, is_read_only: bool) {
        self.is_read_only.store(is_read_only, Ordering::SeqCst);
        self.notify();
    }

    /// Wakes the threads waiting for this node.
    pub(super) fn notify(&self) {
        // With the lock, a thread can't miss this between its check of the state and the start of waiting.
        let _br = self.br.lock();
        self.br_cond.notify_all();
    }

    /// Asks the thread of the node to send the buffered rows now. Returns the number of the buffer for [`Self::wait_sent`].
    pub(super) fn start_flush(&self) -> u64 {
        let br = self.br.lock();
        let has_rows = !br.buf.is_empty();
        let target = self.taken_bufs.load(Ordering::SeqCst) + u64::from(has_rows);
        drop(br);
        if has_rows {
            // If there is a message already, the thread hasn't taken the rows yet.
            let _ = self.wake.0.try_send(());
        }
        target
    }

    /// Waits until the buffer is sent, up to `deadline`.
    pub(super) fn wait_sent(&self, target: u64, deadline: Instant) {
        let mut br = self.br.lock();
        while self.sent_bufs.load(Ordering::SeqCst) < target && !self.is_stopping() {
            if self.br_cond.wait_until(&mut br, deadline).timed_out() {
                return;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn set_state(&self, saturation: f64, is_ready: bool) {
        self.avg_saturation.lock().set(saturation);
        self.set_broken(!is_ready);
    }

    /// Dials the node if there is no connection to it.
    fn check_health(&self) {
        let mut conn = self.conn.lock();
        if conn.bc.is_some() {
            // The node looks healthy.
            return;
        }
        if self.rpc_not_supported_deadline.load(Ordering::SeqCst) > fasttime::unix_timestamp() {
            // Do not attempt to re-connect.
            return;
        }
        match self.dial() {
            Ok(bc) => {
                infof!("successfully dialed -storageNode={}", Quoted(self.addr()));
                conn.has_dial_error = false;
                conn.bc = Some(bc);
                self.set_broken(false);
            }
            Err(e) => {
                self.set_broken(true);
                // Log the error only once.
                if !std::mem::replace(&mut conn.has_dial_error, true) {
                    warnf!("cannot dial storageNode {}: {:#}", Quoted(self.addr()), e);
                }
            }
        }
    }

    fn dial(&self) -> Result<BufferedConn> {
        let compression = if *DISABLE_COMPRESSION.get() { 0 } else { 1 };
        let mut dial_error = None;
        let dial = || match self.dialer.dial() {
            Ok(c) => Ok(Arc::new(c) as Arc<dyn Conn>),
            Err(e) => {
                self.metrics.dial_errors.inc();
                dial_error = Some(e.to_string());
                Err(anyhow!("{e}"))
            }
        };
        let result = handshake::vminsert_client_with_dialer(dial, compression);
        result.map_err(|e| match dial_error {
            Some(e) => anyhow!(e),
            None => {
                self.metrics.handshake_errors.inc();
                e.context("handshake error")
            }
        })
    }

    /// Closes the connection after an error. The next one is made by [`Self::check_health`].
    fn close_conn(&self, conn: &mut ConnState) {
        if let Some(bc) = conn.bc.take() {
            bc.close();
        }
        self.set_broken(true);
        self.metrics.connection_errors.inc();
    }

    fn send(&self, bc: &BufferedConn, buf: &[u8]) -> Result<()> {
        if bc.is_legacy {
            return send_to_conn(bc, buf);
        }
        send_rpc_request_to_conn(bc, self.options.rpc_call.versioned_name, buf, compress_level())
    }

    /// Sends the rows if the node is ready. Returns false if they must go to another node.
    fn send_buf_rows_nonblocking(&self, br: &BufRows) -> bool {
        if !self.is_ready() {
            return false;
        }
        let mut conn = self.conn.lock();
        // The node isn't dialed here, since this could block the caller for long. `check_health` does this if the rows can't be sent.
        let Some(bc) = &conn.bc else { return false };
        if bc.is_legacy && self.options.rpc_call.name != METRIC_ROWS_RPC_CALL.name {
            // Only samples can be sent in the legacy mode.
            // Drop the data, because most likely it's not possible to re-route it.
            self.metrics.rows_dropped_on_unsupported_rpc.add(br.rows as u64);
            throttled_warnf!(
                CANNOT_SEND_BUFS_LOGGER,
                "cannot send {} bytes with {} rows to -storageNode={}; storageNode doesn't support RPC={}. \
                 Perform upgrade of esstorage to the same version as esinsert",
                br.buf.len(),
                br.rows,
                Quoted(self.addr()),
                Quoted(self.options.rpc_call.versioned_name)
            );
            return true;
        }

        let start = clock::monotonic_nanos();
        let result = self.send(bc, &br.buf);
        let now = clock::monotonic_nanos();
        self.metrics.send_duration_seconds.add((now - start) as f64 / 1e9);
        // Skip the sample if no time has elapsed since the previous send, since it would make the average NaN.
        let elapsed = now - conn.last_send_time;
        if elapsed > 0 {
            self.avg_saturation.lock().add((now - start) as f64 / elapsed as f64);
        }
        conn.last_send_time = now;

        let Err(err) = result else {
            self.rpc_not_supported_deadline.store(0, Ordering::SeqCst);
            self.metrics.rows_sent.add(br.rows as u64);
            return true;
        };
        if err.is::<ReadOnlyError>() {
            // The data wasn't accepted, so it goes to the remaining nodes.
            self.set_read_only(true);
            return false;
        }
        if err.is::<RpcNotSupportedError>() {
            let deadline = fasttime::unix_timestamp() + UNSUPPORTED_RPC_RETRY_SECONDS;
            self.rpc_not_supported_deadline.store(deadline, Ordering::SeqCst);
        }
        throttled_warnf!(
            CANNOT_SEND_BUFS_LOGGER,
            "cannot send {} bytes with {} rows to -storageNode={}: {:#}; closing the connection to storageNode and \
             re-routing this data to healthy storage nodes",
            br.buf.len(),
            br.rows,
            Quoted(self.addr()),
            err
        );
        self.close_conn(&mut conn);
        false
    }

    /// Checks periodically whether a node in read-only mode accepts data again.
    pub(super) fn read_only_checker(&self) {
        let mut ticker = Ticker::new(READ_ONLY_CHECK_INTERVAL);
        while ticker.wait(&self.options.stop) {
            self.check_read_only_mode();
        }
    }

    pub(super) fn check_read_only_mode(&self) {
        if !self.is_read_only() {
            return;
        }
        let mut conn = self.conn.lock();
        let Some(bc) = &conn.bc else { return };
        match self.send(bc, &[]) {
            Ok(()) => self.set_read_only(false),
            Err(err) if err.is::<ReadOnlyError>() => {}
            Err(err) => {
                errorf!("cannot check storage readonly mode for -storageNode={}: {:#}", Quoted(self.addr()), err);
                self.close_conn(&mut conn);
            }
        }
    }
}

impl StorageNodesBucket {
    /// Sends the buffer of the node `idx` and its replicas until the nodes are stopped.
    pub(super) fn run(&self, idx: usize) {
        let replicas = usize::try_from(*REPLICATION_FACTOR.get()).unwrap_or(0).clamp(1, self.sns.len());
        let sn = &self.sns[idx];
        let stop = &sn.options.stop;
        let mut ticker = Ticker::new(FLUSH_INTERVAL);
        let mut br = BufRows::default();
        let mut last_reset_time = fasttime::unix_timestamp();
        let mut must_stop = false;
        while !must_stop {
            if sn.br.lock().buf.is_empty() {
                // The buffer is flushed for the last time after the stop.
                must_stop = !ticker.wait_or_wake(stop, &sn.wake.1);
            }
            {
                let mut buffered = sn.br.lock();
                std::mem::swap(&mut *buffered, &mut br);
                if !br.buf.is_empty() {
                    sn.taken_bufs.fetch_add(1, Ordering::SeqCst);
                }
                sn.br_cond.notify_all();
            }
            let now = fasttime::unix_timestamp();
            if br.buf.len() < br.buf.capacity() / 4 && now.saturating_sub(last_reset_time) > BUF_SHRINK_SECONDS {
                // Reduce the memory usage after spikes.
                br.buf.shrink_to_fit();
                last_reset_time = now;
            }
            sn.check_health();
            if br.buf.is_empty() {
                continue;
            }
            while !self.send_buf_to_replicas_nonblocking(&br, idx, replicas) {
                if !wait_unless_stopped(stop, add_jitter_to_duration(FLUSH_INTERVAL)) {
                    errorf!(
                        "dropping {} rows on graceful shutdown, since all the vmstorage nodes are unavailable",
                        br.rows
                    );
                    return;
                }
                sn.check_health();
            }
            br.reset();
            sn.sent_bufs.fetch_add(1, Ordering::SeqCst);
            sn.notify();
        }
    }

    /// Sends the rows to `replicas` nodes, starting from the node `sn_idx`. Returns false if they couldn't be sent to any node.
    pub(super) fn send_buf_to_replicas_nonblocking(&self, br: &BufRows, sn_idx: usize, replicas: usize) -> bool {
        let count = self.sns.len();
        let mut used = vec![false; count];
        for i in 0..replicas {
            // A node which has got the rows is skipped.
            let sent_to = (0..count)
                .map(|attempt| (sn_idx + i + attempt) % count)
                .find(|&idx| !used[idx] && self.sns[idx].send_buf_rows_nonblocking(br));
            if let Some(idx) = sent_to {
                used[idx] = true;
                continue;
            }
            if i == 0 {
                // The data wasn't replicated at all.
                throttled_warnf!(
                    CANNOT_REPLICATE_LOGGER,
                    "cannot push {} bytes with {} rows to storage nodes, since all the nodes are temporarily unavailable; \
                     re-trying to send the data soon",
                    br.buf.len(),
                    br.rows
                );
                return false;
            }
            // Sending the data again may result in uncontrolled duplicate data, so just emit a warning.
            ROWS_INCOMPLETELY_REPLICATED.add(br.rows as u64);
            throttled_warnf!(
                INCOMPLETE_REPLICATION_LOGGER,
                "cannot make a copy #{} out of {} copies according to -replicationFactor={} for {} bytes with {} rows, \
                 since a part of storage nodes is temporarily unavailable",
                i + 1,
                replicas,
                REPLICATION_FACTOR.get(),
                br.buf.len(),
                br.rows
            );
            return true;
        }
        true
    }
}
