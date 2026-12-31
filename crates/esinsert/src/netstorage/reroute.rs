//! Accepting rows from requests, and moving them to other nodes if their node can't accept them.
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Error, Result, anyhow, bail};
use esm_runtime::gofmt::Quoted;
use esm_runtime::logger::{LogThrottler, with_throttler};
use esm_runtime::{counter, panicf, throttled_warnf};
use esm_util::httperror::ErrorWithStatusCode;

use super::StorageNodesBucket;
use super::flags::DISABLE_REROUTING_ON_UNAVAILABLE;
use super::node::{StorageNode, wait_unless_stopped};

counter!(REROUTED_ROWS_PROCESSED, r#"vm_rpc_rerouted_rows_processed_total{name="vminsert"}"#);
counter!(REROUTES, r#"vm_rpc_reroutes_total{name="vminsert"}"#);

const LOG_INTERVAL: Duration = Duration::from_secs(5);
/// The time before the next attempt if a row can't be sent anywhere.
const RETRY_INTERVAL: Duration = Duration::from_millis(100);
/// The cluster is overloaded if the saturation of its slow nodes exceeds this.
const MAX_CLUSTER_SATURATION: f64 = 0.6;

static DROPPED_SAMPLES_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("droppedSamplesOnOverload", LOG_INTERVAL));
static REROUTING_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("allowSlownessRerouting", LOG_INTERVAL));
static STORAGE_NODES_BECAME_AVAILABLE_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("storageNodesBecameAvailable", LOG_INTERVAL));
static NO_STORAGE_NODES_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| with_throttler("storageNodesUnavailable", LOG_INTERVAL));

/// The rows which couldn't be re-routed because of an error.
struct RerouteError {
    rows_processed: usize,
    err: Error,
}

fn is_same(a: &StorageNode, b: &StorageNode) -> bool {
    std::ptr::eq(a, b)
}

fn count_rerouted(from: &StorageNode, to: &StorageNode) {
    if !is_same(from, to) {
        from.metrics.rows_rerouted_from_here.inc();
        to.metrics.rows_rerouted_to_here.inc();
    }
}

impl StorageNode {
    /// Adds the rows to the buffer if the node is ready and they fit.
    pub(super) fn try_send_buf(&self, buf: &[u8], rows: usize) -> bool {
        if !self.is_ready() {
            // Fast path without locking.
            return false;
        }
        let mut br = self.br.lock();
        if !self.is_ready() || br.buf.len() + buf.len() > self.options.max_buf_size {
            return false;
        }
        br.buf.extend_from_slice(buf);
        br.rows += rows;
        true
    }

    /// Adds a row to the buffer when there is enough space. Returns false if the node is stopped.
    fn send_buf_may_block(&self, row: &[u8]) -> bool {
        let mut br = self.br.lock();
        while br.buf.len() + row.len() > self.options.max_buf_size {
            if self.is_stopping() {
                return false;
            }
            self.br_cond.wait(&mut br);
        }
        br.buf.extend_from_slice(row);
        br.rows += 1;
        true
    }
}

impl StorageNodesBucket {
    /// Passes marshaled `rows` to the node `idx`.
    ///
    /// This doesn't block on the fast path. It may block only if the nodes cannot handle the incoming ingestion rate. This provides
    /// backpressure to the caller.
    ///
    /// The rows go to other nodes if the node is currently unavailable or overloaded.
    pub(super) fn push(&self, idx: usize, buf: &[u8], rows: usize) -> Result<()> {
        let sn = &self.sns[idx];
        if buf.len() > sn.options.max_buf_size {
            panicf!("BUG: len(buf)={} cannot exceed {}", buf.len(), sn.options.max_buf_size);
        }
        sn.metrics.rows_pushed.add(rows as u64);
        if sn.try_send_buf(buf, rows) {
            return Ok(());
        }
        if sn.options.drop_rows_on_overload && !sn.is_read_only() {
            sn.metrics.rows_dropped_on_overload.add(rows as u64);
            throttled_warnf!(
                DROPPED_SAMPLES_LOGGER,
                "some rows are dropped, because -dropSamplesOnOverload is set and vmstorage {} cannot accept new rows now. \
                 See vm_rpc_rows_dropped_on_overload_total metric at /metrics page",
                sn.addr()
            );
            return Ok(());
        }
        // Slow path - the node cannot accept the rows now, so re-route them to other nodes.
        self.reroute_buf_to_other_storage_nodes(sn, buf, rows).map_err(|e| {
            let err = e.context(format!("error when re-routing rows from {}", sn.addr())).context(format!(
                "cannot send {} bytes to storageNode {}",
                buf.len(),
                Quoted(sn.addr())
            ));
            ErrorWithStatusCode { err, status_code: 503 }.into()
        })
    }

    fn reroute_buf_to_other_storage_nodes(&self, sn: &StorageNode, buf: &[u8], rows: usize) -> Result<()> {
        let mut br = sn.br.lock();
        loop {
            if sn.is_stopping() {
                bail!("cannot send {rows} rows because of graceful shutdown");
            }
            if !sn.is_ready() {
                // Wait until the node becomes healthy if there are no others, or if they mustn't get its rows.
                if self.sns.len() == 1 || *DISABLE_REROUTING_ON_UNAVAILABLE.get() {
                    sn.br_cond.wait(&mut br);
                    continue;
                }
                drop(br);
                // Re-route the rows to healthy nodes even if -disableRerouting is set.
                return self.reroute_rows_to_ready_storage_nodes(sn, buf).map_err(|e| {
                    let rows = rows - e.rows_processed;
                    anyhow!("{rows} rows dropped because the current vsmtorage is unavailable and {:#}", e.err)
                });
            }
            if br.buf.len() + buf.len() <= sn.options.max_buf_size {
                // Fast path: the rows fit the buffer now.
                br.buf.extend_from_slice(buf);
                br.rows += rows;
                return Ok(());
            }
            // Slow path: try re-routing the rows, since they don't fit the buffer.
            if self.allow_slowness_rerouting(sn) {
                drop(br);
                return self.reroute_rows_to_free_storage_nodes(sn, buf).map_err(|e| {
                    let rows = rows - e.rows_processed;
                    anyhow!("{rows} rows dropped because the current vmstorage buf is full and {:#}", e.err)
                });
            }
            sn.br_cond.wait(&mut br);
        }
    }

    /// Splits the first row off `src`, and returns its hash and the row.
    fn next_row<'a>(&self, src: &mut &'a [u8]) -> (u64, &'a [u8]) {
        match (self.row_hasher)(src) {
            Ok((h, tail)) => {
                let row = &src[..src.len() - tail.len()];
                *src = tail;
                REROUTED_ROWS_PROCESSED.inc();
                (h, row)
            }
            // The rows have been marshaled by this process.
            Err(e) => panicf!("BUG: cannot unmarshal row: {:#}", e),
        }
    }

    /// Re-routes `src` from `source`, which isn't ready, to ready nodes. It blocks until all the rows are re-routed.
    fn reroute_rows_to_ready_storage_nodes(&self, source: &StorageNode, mut src: &[u8]) -> Result<(), RerouteError> {
        REROUTES.inc();
        let mut rows_processed = 0;
        let stopped = |rows_processed| RerouteError { rows_processed, err: anyhow!("graceful shutdown started") };
        let mut exclude = self.not_ready_idxs_blocking();
        while !src.is_empty() {
            let (h, row) = self.next_row(&mut src);
            let sn = loop {
                let sn = &self.sns[self.nodes_hash.get_node_idx(h, &exclude)];
                if sn.is_ready() {
                    break sn;
                }
                if sn.is_stopping() {
                    return Err(stopped(rows_processed));
                }
                // The node must be excluded, too.
                exclude = self.not_ready_idxs_blocking();
            };
            if !self.enable_slowness_rerouting {
                if !sn.send_buf_may_block(row) {
                    return Err(stopped(rows_processed));
                }
                rows_processed += 1;
                count_rerouted(source, sn);
                continue;
            }
            loop {
                if sn.try_send_buf(row, 1) {
                    count_rerouted(source, sn);
                    break;
                }
                // Try sending the row to another node.
                let exclude = self.not_ready_idxs(Some(sn));
                let other = &self.sns[self.nodes_hash.get_node_idx(h, &exclude)];
                if other.try_send_buf(row, 1) {
                    count_rerouted(source, other);
                    break;
                }
                // The row cannot be sent anywhere without blocking. Try again later.
                if !wait_unless_stopped(&sn.options.stop, RETRY_INTERVAL) {
                    return Err(stopped(rows_processed));
                }
            }
            rows_processed += 1;
        }
        Ok(())
    }

    /// Re-routes `src` from `source`, whose buffer is full, to other nodes.
    ///
    /// It mustn't be called if re-routing from slow nodes is disabled, or if there is a single node.
    fn reroute_rows_to_free_storage_nodes(&self, source: &StorageNode, mut src: &[u8]) -> Result<(), RerouteError> {
        REROUTES.inc();
        let mut rows_processed = 0;
        let mut exclude = self.not_ready_idxs(Some(source));
        while !src.is_empty() {
            let (h, row) = self.next_row(&mut src);
            // Try sending the row to the source first in order to minimize re-routing.
            while !source.try_send_buf(row, 1) {
                let mut sn = &self.sns[self.nodes_hash.get_node_idx(h, &exclude)];
                while !sn.is_ready() && exclude.len() < self.sns.len() {
                    exclude = self.not_ready_idxs(Some(source));
                    sn = &self.sns[self.nodes_hash.get_node_idx(h, &exclude)];
                }
                if sn.try_send_buf(row, 1) {
                    source.metrics.rows_rerouted_from_here.inc();
                    sn.metrics.rows_rerouted_to_here.inc();
                    break;
                }
                // The row cannot be sent to both nodes without blocking. Try again later.
                if !wait_unless_stopped(&source.options.stop, RETRY_INTERVAL) {
                    return Err(RerouteError { rows_processed, err: anyhow!("graceful shutdown started") });
                }
            }
            rows_processed += 1;
        }
        Ok(())
    }

    /// Returns whether rows may go from `source` to other nodes, since it is the slowest one and significantly slower than the cluster on
    /// average.
    pub(super) fn allow_slowness_rerouting(&self, source: &StorageNode) -> bool {
        if !self.enable_slowness_rerouting {
            return false;
        }
        // Zero means that the saturation isn't warmed up yet.
        let source_saturation = source.avg_saturation.lock().value();
        if source_saturation == 0.0 {
            return false;
        }
        let mut saturations = Vec::with_capacity(self.sns.len());
        for sn in self.sns.iter().filter(|sn| sn.is_ready()) {
            let saturation = sn.avg_saturation.lock().value();
            // Do not allow re-routing if there is a slower node.
            if saturation == 0.0 || source_saturation < saturation {
                return false;
            }
            saturations.push(saturation);
        }
        // Do not allow re-routing if there are less than 3 ready nodes.
        if saturations.len() < 3 {
            return false;
        }
        saturations.sort_by(f64::total_cmp);
        // If there are less than 10 nodes, then pick the second-slowest one.
        let p90 = saturations[saturations.len() - 1 - (saturations.len() / 10).max(1)];
        // Do not allow re-routing if the cluster is significantly overloaded, or if the node is slower by less than 20%.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10876
        if p90 > MAX_CLUSTER_SATURATION || source_saturation < 1.2 * p90 {
            return false;
        }
        throttled_warnf!(
            REROUTING_LOGGER,
            "reroute metrics from the slowest storage {} with saturation {:.2}, where cluster p90 saturation is {:.2}",
            Quoted(source.addr()),
            source_saturation,
            p90
        );
        true
    }

    /// Returns the indexes of the nodes which aren't ready, and of `extra`.
    fn not_ready_idxs(&self, extra: Option<&StorageNode>) -> Vec<usize> {
        let is_excluded = |sn: &StorageNode| extra.is_some_and(|extra| is_same(sn, extra)) || !sn.is_ready();
        self.sns.iter().enumerate().filter(|(_, sn)| is_excluded(sn)).map(|(i, _)| i).collect()
    }

    /// Returns the indexes of the nodes which aren't ready. It waits until at least one node is ready, or the nodes are stopped.
    fn not_ready_idxs_blocking(&self) -> Vec<usize> {
        let mut idxs = self.not_ready_idxs(None);
        if idxs.len() < self.sns.len() {
            return idxs;
        }
        throttled_warnf!(
            NO_STORAGE_NODES_LOGGER,
            "all the vmstorage nodes are unavailable; stopping data processing util at least a single node becomes available"
        );
        while wait_unless_stopped(&self.sns[0].options.stop, Duration::from_secs(1)) {
            idxs = self.not_ready_idxs(None);
            let available = self.sns.len() - idxs.len();
            if available > 0 {
                throttled_warnf!(
                    STORAGE_NODES_BECAME_AVAILABLE_LOGGER,
                    "{} vmstorage nodes became available, so continue data processing",
                    available
                );
                break;
            }
        }
        idxs
    }
}
