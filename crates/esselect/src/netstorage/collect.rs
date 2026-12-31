//! `storageNodesRequest`: a request to all the storage nodes at once, and what to make of the failed ones.
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, Sender};
use esm_runtime::gofmt::Quoted;
use esm_runtime::logger::{self, LogThrottler};
use esm_runtime::metrics::Counter;
use esm_runtime::querytracer::Tracer;
use esm_runtime::throttled_warnf;

use super::context::{RequestContext, StopGuard};
use super::errors::{LimitExceededError, RemoteError, TmpBlocksFileError, find, unavailable};
use super::flags::{GLOBAL_REPLICATION_FACTOR, SKIP_SLOW_REPLICAS};
use super::node::StorageNode;
use super::nodes::StorageNodes;
use super::threads;

static PARTIAL_ERRORS_LOGGER: LazyLock<Arc<LogThrottler>> =
    LazyLock::new(|| logger::with_throttler("partialErrors", Duration::from_secs(10)));

struct NodeResult<T> {
    /// The index of the node.
    node: usize,
    result: Result<T>,
}

/// The replication settings which decide whether the response is complete without some of the nodes.
#[derive(Clone, Copy, Debug)]
struct Replication {
    /// The number of failed groups which makes the response incomplete.
    global_factor: i64,
    skip_slow_replicas: bool,
}

impl Replication {
    fn from_flags() -> Self {
        Self { global_factor: *GLOBAL_REPLICATION_FACTOR.get(), skip_slow_replicas: *SKIP_SLOW_REPLICAS.get() }
    }
}

/// The function executed for every node. It gets the index of the node.
type NodeFn<T> = dyn Fn(&RequestContext, &Tracer, usize, &StorageNode) -> Result<T> + Send + Sync;

/// A request which runs on all the nodes. The nodes which haven't answered yet are told to stop when it is dropped.
pub(super) struct NodesRequest<'a, T> {
    nodes: &'a StorageNodes,
    results: Receiver<NodeResult<T>>,
    qt: &'a Tracer,
    /// The tracers of the nodes. They aren't children of `qt` until the node has finished, since `qt` cannot be printed before that.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8114>
    node_tracers: Vec<Option<Tracer>>,
    _stop: StopGuard,
}

impl StorageNodes {
    /// Starts `f` for every node.
    pub(super) fn request<'a, T: Send + 'static>(
        &'a self,
        ctx: &RequestContext,
        qt: &'a Tracer,
        f: impl Fn(&RequestContext, &Tracer, usize, &StorageNode) -> Result<T> + Send + Sync + 'static,
    ) -> NodesRequest<'a, T> {
        let (ctx, stop) = ctx.with_stop();
        let (tx, results) = crossbeam_channel::bounded(self.nodes.len());
        let new_tracer = |node: &Arc<StorageNode>| qt.new_orphan(format_args!("rpc at vmstorage {}", node.addr()));
        let node_tracers: Vec<Tracer> = self.nodes.iter().map(new_tracer).collect();
        let f: Arc<NodeFn<T>> = Arc::new(f);
        for (i, (node, qt)) in self.nodes.iter().zip(&node_tracers).enumerate() {
            let (ctx, qt, node, f, node_tx) = (ctx.clone(), qt.clone(), Arc::clone(node), Arc::clone(&f), tx.clone());
            let run = move || send(&node_tx, i, f(&ctx, &qt, i, &node));
            if self.nodes.len() == 1 {
                // There is nothing else to wait for.
                run();
            } else if let Err(e) = threads::spawn(run) {
                send(&tx, i, Err(anyhow!(e).context("cannot start a thread for the request")));
            }
        }
        NodesRequest {
            nodes: self,
            results,
            qt,
            node_tracers: node_tracers.into_iter().map(Some).collect(),
            _stop: stop,
        }
    }
}

/// The channel has a place for every node. The receiver is gone if the result isn't needed anymore.
fn send<T>(tx: &Sender<NodeResult<T>>, node: usize, result: Result<T>) {
    let _ = tx.send(NodeResult { node, result });
}

/// The outcome of a request within a group of nodes.
#[derive(Default)]
struct GroupState {
    results: usize,
    errors: Vec<anyhow::Error>,
}

/// Whether the request is pointless after the error, even if other nodes have the same data.
fn is_fatal(err: &anyhow::Error) -> Option<&'static str> {
    // The errors of vmstorage usually mean misconfiguration at vmstorage, which must be known by the caller, so it is fixed ASAP.
    // Hitting maxConcurrentRequests limit is not fatal if replicationFactor > 1, and so are the errors of other vmselect nodes.
    let is_temporary = |msg: &str| {
        ["search.maxConcurrentRequests", "clusternative.maxConcurrentRequests", "vmselectClusterNative"]
            .iter()
            .any(|s| msg.contains(s))
    };
    if find::<RemoteError>(err).is_some_and(|e| !is_temporary(&e.0)) {
        return Some("cancel request because of error in other vmstorage nodes");
    }
    if find::<LimitExceededError>(err).is_some() {
        return Some("cancel request because query complexity limit was exceeded");
    }
    find::<TmpBlocksFileError>(err).map(|_| "cancel request because vmselect cannot store the received data")
}

impl<T> NodesRequest<'_, T> {
    /// Adds the tracers of the nodes which haven't answered.
    fn finish_tracers(&mut self, msg: &str) {
        for (node, qt) in self.nodes.nodes.iter().zip(&mut self.node_tracers) {
            if qt.take().is_none() {
                continue;
            }
            // The thread of the node may still use its tracer.
            self.qt.new_child(format_args!("rpc at vmstorage: {}: {msg}", node.addr())).done();
        }
    }

    fn finish_tracer(&mut self, node: usize, err: Option<&anyhow::Error>) {
        let Some(qt) = self.node_tracers.get_mut(node).and_then(Option::take) else { return };
        match err {
            Some(err) => qt.donef(format_args!("error: {err:#}")),
            None => qt.done(),
        }
        self.qt.add_child(&qt);
    }

    /// Waits for the next node. All of them answer before the deadline, since their connections have it too.
    fn next(&mut self) -> (usize, Result<T>) {
        let (node, result) = match self.results.recv() {
            Ok(NodeResult { node, result }) => (node, result),
            // The thread has panicked, which stops release builds.
            Err(_) => {
                let node = self.node_tracers.iter().position(Option::is_some).unwrap_or(0);
                (node, Err(anyhow!("the thread of the request has been terminated")))
            }
        };
        self.finish_tracer(node, result.as_ref().err());
        (node, result)
    }

    /// Passes the results to `f`. All the nodes must succeed.
    pub(super) fn collect_all(mut self, mut f: impl FnMut(T)) -> Result<()> {
        for _ in 0..self.nodes.nodes.len() {
            match self.next().1 {
                Ok(v) => f(v),
                Err(err) => {
                    // Return the error without waiting for responses from other vmstorage nodes.
                    self.finish_tracers("cancel request because of error in other vmstorage nodes");
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// Passes the results to `f`, and returns whether the response is partial.
    ///
    /// It is partial if too many nodes have failed for the replication factor. This is an error if `deny_partial_response` is set.
    pub(super) fn collect(
        self,
        deny_partial_response: bool,
        partial_results: &Counter,
        f: impl FnMut(T),
    ) -> Result<bool> {
        self.collect_replicated(Replication::from_flags(), deny_partial_response, partial_results, f)
    }

    fn collect_replicated(
        mut self,
        replication: Replication,
        deny_partial_response: bool,
        partial_results: &Counter,
        mut f: impl FnMut(T),
    ) -> Result<bool> {
        let global_factor = replication.global_factor;
        let nodes = self.nodes;
        let mut states: Vec<GroupState> = (0..nodes.groups_count).map(|_| GroupState::default()).collect();
        let mut failed_groups = 0;
        for _ in 0..nodes.nodes.len() {
            let (node, result) = self.next();
            let group = &nodes.nodes[node].group;
            let state = &mut states[group.id];
            match result {
                Ok(v) => {
                    f(v);
                    state.results += 1;
                    if replication.skip_slow_replicas && has_all_data(nodes, &states, global_factor) {
                        // The remaining nodes have only copies of the collected data.
                        // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/711
                        self.finish_tracers("cancel request because -search.skipSlowReplicas is set and every group returned the needed number of responses according to replicationFactor");
                        return Ok(false);
                    }
                }
                Err(err) => {
                    if let Some(msg) = is_fatal(&err) {
                        self.finish_tracers(msg);
                        let is_local = find::<TmpBlocksFileError>(&err).is_some();
                        return Err(if is_local { unavailable(err) } else { err });
                    }
                    state.errors.push(err);
                    // Count the group only once.
                    let errors = state.errors.len() as i64;
                    failed_groups += i64::from(errors == group.replication_factor.max(1));
                    if deny_partial_response && errors >= group.replication_factor && failed_groups >= global_factor {
                        self.finish_tracers(&format!(
                            "cancel request because partial responses are denied and replicationFactor={} vmstorage nodes at group {} failed to return response",
                            group.replication_factor,
                            Quoted(&group.name)
                        ));
                        let err = state.errors.pop().unwrap_or_else(|| anyhow!("BUG: missing error"));
                        return Err(unavailable(err));
                    }
                }
            }
        }
        if failed_groups < global_factor {
            // The other groups have all the data.
            return Ok(false);
        }

        let has_results = states.iter().any(|s| s.results > 0);
        let mut first_err = None;
        for (id, state) in states.into_iter().enumerate() {
            let errors = state.errors.len();
            let Some(err) = state.errors.into_iter().next() else { continue };
            if let Some(node) = nodes.nodes.iter().find(|node| node.group.id == id) {
                throttled_warnf!(
                    PARTIAL_ERRORS_LOGGER,
                    "{} out of {} vmstorage nodes at group {} were unavailable during the query; a sample error: {:#}",
                    errors,
                    node.group.nodes_count,
                    Quoted(&node.group.name),
                    err
                );
            }
            // Return only the first error, since it has no sense in returning all errors.
            first_err.get_or_insert(err);
        }
        match first_err {
            Some(err) if deny_partial_response || !has_results => Err(unavailable(err)),
            None => Ok(false),
            Some(_) => {
                // This allows returning responses if a part of vmstorage nodes are temporarily unavailable.
                // The error isn't returned, since it may spam logs on busy vmselect.
                partial_results.inc();
                Ok(true)
            }
        }
    }
}

/// Whether enough groups have returned enough results, so the other nodes have only copies of them.
fn has_all_data(nodes: &StorageNodes, states: &[GroupState], global_factor: i64) -> bool {
    let is_full = |(id, state): (usize, &GroupState)| {
        let group = nodes.nodes.iter().map(|node| &node.group).find(|group| group.id == id);
        group.is_some_and(|g| state.results > 0 && state.results as i64 > g.nodes_count as i64 - g.replication_factor)
    };
    let full_groups = states.iter().enumerate().filter(|&s| is_full(s)).count();
    full_groups as i64 > states.len() as i64 - global_factor
}

#[cfg(test)]
#[path = "collect_tests.rs"]
mod tests;
