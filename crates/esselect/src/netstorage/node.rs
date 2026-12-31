//! `storageNode`: a storage node with its connections.
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_http::handshake::{BufferedConn, Conn, esselect_client};
use esm_http::netutil::{ConnPool, normalize_addr};
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, Set};
use esm_runtime::querytracer::Tracer;
use esm_runtime::{clock, fatalf};

use super::context::{RequestContext, is_canceled};
use super::errors::{
    CannotObtainConnError, LimitExceededError, RemoteError, TmpBlocksFileError, find, is_conn_closed, is_timeout,
};
use super::flags::{VMSTORAGE_DIAL_TIMEOUT, VMSTORAGE_USER_TIMEOUT};
use super::nodes::NodeGroup;
use super::wire::{RequestWriter, read_bytes};

/// The port of `vmstorage` for `vmselect`.
const DEFAULT_PORT: u16 = 8401;

const MAX_TRACE_JSON_SIZE: usize = 1024 * 1024;

const NANOS_PER_SEC: i64 = 1_000_000_000;

/// The counters of requests of a kind and of their errors.
pub(super) struct RequestCounters {
    pub(super) requests: Arc<Counter>,
    pub(super) errors: Arc<Counter>,
}

impl RequestCounters {
    fn new(ms: &Set, action: &str, addr: &str) -> Self {
        let counter = |name: &str| {
            let labels = format!(r#"action="{action}", type="rpcClient", name="vmselect", addr={}"#, Quoted(addr));
            ms.new_counter(&format!("{name}{{{labels}}}"))
        };
        Self { requests: counter("vm_requests_total"), errors: counter("vm_request_errors_total") }
    }

    /// Counts the call of `f`.
    pub(super) fn count<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.requests.inc();
        f().inspect_err(|_| self.errors.inc())
    }
}

pub(super) struct StorageNode {
    /// The group this node belongs to.
    pub(super) group: Arc<NodeGroup>,
    conn_pool: Arc<ConnPool>,
    /// The number of running requests, which Go declares as a counter.
    concurrent_queries: Arc<Counter>,
    pub(super) register_metric_names: RequestCounters,
    pub(super) delete_series: RequestCounters,
    pub(super) label_names: RequestCounters,
    pub(super) label_values: RequestCounters,
    pub(super) tag_value_suffixes: RequestCounters,
    pub(super) tsdb_status: RequestCounters,
    pub(super) series_count: RequestCounters,
    pub(super) search_metric_names: RequestCounters,
    pub(super) search: RequestCounters,
    pub(super) tenants: RequestCounters,
    pub(super) metrics_metadata: RequestCounters,
    pub(super) metric_blocks_read: Arc<Counter>,
}

/// Decrements the counter when dropped.
struct Running<'a>(&'a Counter);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.dec();
    }
}

/// Closes the connection unless it is returned to the pool.
struct UsedConn<'a> {
    pool: &'a ConnPool,
    bc: Option<BufferedConn>,
}

impl UsedConn<'_> {
    fn put(mut self) {
        if let Some(bc) = self.bc.take() {
            self.pool.put(bc);
        }
    }
}

impl Drop for UsedConn<'_> {
    fn drop(&mut self) {
        if let Some(bc) = &self.bc {
            bc.close();
        }
    }
}

impl StorageNode {
    pub(super) fn new(ms: &Set, group: Arc<NodeGroup>, addr: &str) -> Self {
        let addr = normalize_addr(addr, DEFAULT_PORT)
            .unwrap_or_else(|e| fatalf!("cannot normalize -storageNode={}: {:#}", Quoted(addr), e));
        let (dial_timeout, user_timeout) = (*VMSTORAGE_DIAL_TIMEOUT.get(), *VMSTORAGE_USER_TIMEOUT.get());
        // There is no need in requests compression, since vmselect requests are usually very small.
        let conn_pool = ConnPool::new(ms, "vmselect", &addr, esselect_client, 0, dial_timeout, user_timeout);
        let counters = |action: &str| RequestCounters::new(ms, action, &addr);
        let labels = format!(r#"name="vmselect", addr={}"#, Quoted(&addr));
        Self {
            group,
            conn_pool,
            concurrent_queries: ms.new_counter(&format!("vm_concurrent_queries{{{labels}}}")),
            register_metric_names: counters("registerMetricNames"),
            delete_series: counters("deleteSeries"),
            label_names: counters("labelNames"),
            label_values: counters("labelValues"),
            tag_value_suffixes: counters("tagValueSuffixes"),
            tsdb_status: counters("tsdbStatus"),
            series_count: counters("seriesCount"),
            search_metric_names: counters("searchMetricNames"),
            search: counters("search"),
            tenants: counters("tenants"),
            metrics_metadata: counters("metricsMetadata"),
            metric_blocks_read: ms.new_counter(&format!("vm_metric_blocks_read_total{{{labels}}}")),
        }
    }

    pub(super) fn addr(&self) -> &str {
        self.conn_pool.addr()
    }

    pub(super) fn must_stop(&self) {
        self.conn_pool.must_stop();
    }

    /// Calls the RPC function. `f` sends the args and reads the response. It is called again if the first attempt fails because of a
    /// problem with the connection.
    pub(super) fn call<T>(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        func_name: &str,
        mut f: impl FnMut(&BufferedConn) -> Result<T>,
    ) -> Result<T> {
        let qt = qt.new_child(format_args!("rpc call {func_name}()"));
        let mut result = self.call_once(ctx, &qt, func_name, &mut f, false);
        if let Err(err) = &result
            && may_retry(err)
        {
            // Repeat the query in the hope the error was temporary.
            let qt_retry = qt.new_child(format_args!("retry rpc call {func_name}() after error"));
            // A connection which was closed by the node is likely not the only such one in the pool, so a new one is needed.
            result = self.call_once(ctx, &qt_retry, func_name, &mut f, is_conn_closed(err));
            qt_retry.done();
        }
        qt.done();
        result
    }

    fn call_once<T>(
        &self,
        ctx: &RequestContext,
        qt: &Tracer,
        func_name: &str,
        f: &mut impl FnMut(&BufferedConn) -> Result<T>,
        force_new_conn: bool,
    ) -> Result<T> {
        self.concurrent_queries.inc();
        let _running = Running(&self.concurrent_queries);

        ctx.check()?;
        let check = || ctx.check();
        let bc = if force_new_conn { self.conn_pool.dial(&check) } else { self.conn_pool.get(&check) };
        let conn = UsedConn { pool: &self.conn_pool, bc: Some(bc.context(CannotObtainConnError)?) };
        let Some(bc) = &conn.bc else { return Err(CannotObtainConnError.into()) };

        let time_left = ctx.time_left();
        // Extend the connection deadline by 2 seconds, so the remote storage could return `timeout` error
        // without the need to break the connection.
        bc.set_deadline(Some(clock::monotonic_nanos().saturating_add(time_left).saturating_add(2 * NANOS_PER_SEC)))
            .context("cannot set connection deadline")?;
        // Send the remaining timeout instead of deadline to remote server, since it may have different time.
        let timeout_secs = u32::try_from(time_left.max(0) / NANOS_PER_SEC + 1).unwrap_or(u32::MAX);
        RequestWriter::default()
            .bytes(func_name.as_bytes())
            .byte(u8::from(qt.enabled()))
            .uint32(timeout_secs)
            .write(bc)
            .with_context(|| format!("cannot send funcName={} to the server", Quoted(func_name)))?;

        let result = f(bc);
        let is_conn_usable = match &result {
            Ok(_) => true,
            // The node has sent the whole response.
            Err(err) => find::<RemoteError>(err).is_some() || is_canceled(err),
        };
        let trace = if is_conn_usable { read_trace(qt, bc) } else { Ok(()) };
        let result = result.map_err(|err| {
            let timeout = match time_left / NANOS_PER_SEC {
                secs if is_timeout(&err) => format!(" with timeout {secs}s"),
                _ => String::new(),
            };
            let remote_addr = bc.remote_addr();
            err.context(format!(
                "cannot execute funcName={} on vmstorage {}{timeout}",
                Quoted(func_name),
                Quoted(&remote_addr)
            ))
        });
        if is_conn_usable && trace.is_ok() {
            conn.put();
        }
        result.and_then(|v| trace.map(|()| v))
    }
}

/// Whether the request may succeed when it is repeated.
fn may_retry(err: &anyhow::Error) -> bool {
    let is_final = find::<LimitExceededError>(err).is_some()
        // vmselect cannot store the received data.
        || find::<TmpBlocksFileError>(err).is_some()
        || find::<RemoteError>(err).is_some()
        // The pool is exhausted, or the node is unavailable.
        || find::<CannotObtainConnError>(err).is_some()
        || is_timeout(err)
        || is_canceled(err);
    !is_final
}

fn read_trace(qt: &Tracer, bc: &BufferedConn) -> Result<()> {
    let trace = read_bytes(bc, MAX_TRACE_JSON_SIZE).context("cannot read trace from the server")?;
    qt.add_json(&trace).context("cannot parse trace read from the server")
}
