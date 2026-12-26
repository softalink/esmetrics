//! `server.go`: accepting and serving the connections of `vmselect`.
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender};
use vm_http::handshake::{self, CANCEL_REQUEST_MARKER, Conn};
use vm_http::netutil::TcpListener;
use vm_protocol::ingestserver::ConnsMap;
use vm_runtime::metrics::{self, Counter, get_or_create_counter};
use vm_runtime::querytracer::Tracer;
use vm_runtime::{clock, errorf, infof, warnf};
use vm_util::fasttime;

use super::conn::ServerConn;
use super::requests::process_rpc;
use super::rpc::RequestCtx;
use super::{Api, ContextError};

const MAX_RPC_NAME_SIZE: usize = 128;

/// The limits of a [`Server`].
#[derive(Clone, Debug)]
pub struct Limits {
    /// The maximum number of requests processed at once. The other ones wait for their turn.
    pub max_concurrent_requests: usize,
    /// The name of the flag with `max_concurrent_requests`.
    pub max_concurrent_requests_flag_name: &'static str,
    /// The maximum time a request waits for its turn.
    pub max_queue_duration: Duration,
    /// The name of the flag with `max_queue_duration`.
    pub max_queue_duration_flag_name: &'static str,
}

pub(super) struct Metrics {
    concurrency_limit_reached: Arc<Counter>,
    concurrency_limit_timeout: Arc<Counter>,
    conn_errors: Arc<Counter>,
    pub(super) register_metric_names: Arc<Counter>,
    pub(super) delete_series: Arc<Counter>,
    pub(super) label_names: Arc<Counter>,
    pub(super) label_values: Arc<Counter>,
    pub(super) tag_value_suffixes: Arc<Counter>,
    pub(super) series_count: Arc<Counter>,
    pub(super) tsdb_status: Arc<Counter>,
    pub(super) search_metric_names: Arc<Counter>,
    pub(super) search: Arc<Counter>,
    pub(super) tenants: Arc<Counter>,
    pub(super) search_metadata: Arc<Counter>,
    pub(super) blocks_read: Arc<Counter>,
}

impl Metrics {
    fn new(addr: &str) -> Self {
        let counter = |name: &str| get_or_create_counter(&format!("{name}{{addr={addr:?}}}"));
        let rpc = |action: &str| {
            get_or_create_counter(&format!("vm_vmselect_rpc_requests_total{{action=\"{action}\",addr={addr:?}}}"))
        };
        Self {
            concurrency_limit_reached: counter("vm_vmselect_concurrent_requests_limit_reached_total"),
            concurrency_limit_timeout: counter("vm_vmselect_concurrent_requests_limit_timeout_total"),
            conn_errors: counter("vm_vmselect_conn_errors_total"),
            register_metric_names: rpc("registerMetricNames"),
            delete_series: rpc("deleteSeries"),
            label_names: rpc("labelNames"),
            label_values: rpc("labelValues"),
            tag_value_suffixes: rpc("tagValueSuffixes"),
            series_count: rpc("seriesCount"),
            tsdb_status: rpc("tsdbStatus"),
            search_metric_names: rpc("searchMetricNames"),
            search: rpc("search"),
            tenants: rpc("tenants"),
            search_metadata: rpc("searchMetadata"),
            blocks_read: counter("vm_vmselect_metric_blocks_read_total"),
        }
    }
}

/// A slot of the concurrency limiter.
pub(super) struct Slot<'a>(&'a Receiver<()>);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        // The slot was taken by sending into the channel, so there is a value.
        let _ = self.0.try_recv();
    }
}

/// The state shared by the threads of a [`Server`].
pub(super) struct Shared {
    pub(super) api: Box<dyn Api>,
    pub(super) metrics: Metrics,
    limits: Limits,
    disable_response_compression: bool,
    limit_tx: Sender<()>,
    limit_rx: Receiver<()>,
    conns: Arc<ConnsMap>,
    open_conns: Arc<AtomicUsize>,
    stopping: AtomicBool,
}

impl Shared {
    pub(super) fn begin_concurrent_request(&self, ctx: &RequestCtx<'_>) -> Result<Slot<'_>> {
        if self.limit_tx.try_send(()).is_ok() {
            return Ok(Slot(&self.limit_rx));
        }
        let limits = &self.limits;
        let d = Duration::from_secs(ctx.timeout).min(limits.max_queue_duration);
        self.metrics.concurrency_limit_reached.inc();
        if self.limit_tx.send_timeout((), d).is_ok() {
            ctx.qt.printf(format_args!(
                "wait in queue because -{}={} concurrent requests are executed",
                limits.max_concurrent_requests_flag_name, limits.max_concurrent_requests
            ));
            return Ok(Slot(&self.limit_rx));
        }
        self.metrics.concurrency_limit_timeout.inc();
        // Go prints the duration with `%d` here, so it is in nanoseconds.
        Err(anyhow!(
            "couldn't start executing the request in {:.3} seconds, since -{}={} concurrent requests \
             are already executed. Possible solutions: to reduce the query load; to add more compute resources to the server; \
             to increase -{}={}; to increase -{}",
            d.as_secs_f64(),
            limits.max_concurrent_requests_flag_name,
            limits.max_concurrent_requests,
            limits.max_queue_duration_flag_name,
            limits.max_queue_duration.as_nanos(),
            limits.max_concurrent_requests_flag_name
        ))
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn serve_conn(&self, conn: &Arc<ServerConn>) {
        // Responses are compressed even if their blocks already are, since the metric names and
        // the recently added blocks compress well.
        let level = i32::from(!self.disable_response_compression);
        let remote = conn.remote_addr();
        let bc = match handshake::vmselect_server(Arc::clone(conn) as Arc<dyn Conn>, level) {
            Ok(bc) => bc,
            Err(err) => {
                // The connection is closed by `Server::must_stop`.
                if self.is_stopping() {
                    return;
                }
                if handshake::is_timeout_network_error(&err) {
                    warnf!(
                        "cannot complete vmselect handshake due to network timeout error with client {:?}: {:#}. \
                         If errors are transient and infrequent increase -rpc.handshakeTimeout and -vmstorageDialTimeout on client and server side. Check vmselect logs for errors",
                        remote,
                        err
                    );
                } else if handshake::is_client_network_error(&err) {
                    warnf!(
                        "cannot complete vmselect handshake due to network error with client {:?}: {:#}. \
                         Check vmselect logs for errors",
                        remote,
                        err
                    );
                } else if !handshake::is_tcp_healthcheck(&err) {
                    errorf!("cannot perform vmselect handshake with client {:?}: {:#}", remote, err);
                }
                return;
            }
        };
        if let Err(err) = self.process_conn(conn, &bc)
            && !self.is_stopping()
        {
            self.metrics.conn_errors.inc();
            errorf!("cannot process vmselect conn {}: {:#}", remote, err);
        }
    }

    fn process_conn(&self, conn: &ServerConn, bc: &handshake::BufferedConn) -> Result<()> {
        let mut ctx = RequestCtx::new(conn, bc);
        loop {
            match self.process_request(&mut ctx) {
                Ok(true) => ctx.flush()?,
                Ok(false) => return Ok(()),
                Err(err) if is_expected_error(&err) => return Ok(()),
                Err(err) => {
                    if err.downcast_ref() == Some(&ContextError::DeadlineExceeded) {
                        return Err(err.context(format!("cannot process vmselect request in {} seconds", ctx.timeout)));
                    }
                    return Err(err.context("cannot process vmselect request"));
                }
            }
        }
    }

    /// Returns false if the client has closed the connection.
    fn process_request(&self, ctx: &mut RequestCtx<'_>) -> Result<bool> {
        // There is no deadline for the name, since idle connections may wait for it for long.
        ctx.bc.set_read_deadline(None).context("cannot reset read deadline")?;
        if !ctx.read_packet_or_eof(MAX_RPC_NAME_SIZE).context("cannot read rpcName")? {
            return Ok(false);
        }
        // The marker of a request which has already been answered.
        if ctx.data_buf == CANCEL_REQUEST_MARKER.as_bytes() {
            return Ok(true);
        }
        let Ok(rpc_name) = String::from_utf8(ctx.data_buf.clone()) else {
            bail!("unsupported rpcName: {:?}", String::from_utf8_lossy(&ctx.data_buf));
        };
        ctx.set_args_deadline()?;
        let trace_enabled = ctx.read_bool().context("cannot read traceEnabled")?;
        ctx.qt = Tracer::new(trace_enabled, format_args!("rpc call {rpc_name}() at vmstorage"));
        let timeout = ctx.read_u32().with_context(|| format!("cannot read timeout for the request {rpc_name:?}"))?;
        ctx.timeout = u64::from(timeout);
        ctx.deadline = fasttime::unix_timestamp() + ctx.timeout;

        process_rpc(self, ctx, &rpc_name).with_context(|| format!("cannot execute {rpc_name:?}"))?;

        ctx.qt.done();
        let trace = ctx.qt.to_json();
        ctx.write_bytes(trace.as_bytes())
            .with_context(|| format!("cannot send trace with length {} bytes to vmselect", trace.len()))?;
        Ok(true)
    }
}

/// Whether the error is the client's business only.
fn is_expected_error(err: &anyhow::Error) -> bool {
    err.downcast_ref() == Some(&ContextError::Canceled)
        || err.chain().filter_map(|e| e.downcast_ref::<io::Error>()).any(|e| {
            // The connection was interrupted by a network glitch or by the client, which
            // notices it on its own.
            matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset)
        })
}

fn accept_loop(ln: &TcpListener, shared: &Arc<Shared>) {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    loop {
        let accepted = ln.accept();
        if shared.is_stopping() {
            break;
        }
        let conn = accepted
            .and_then(|a| a.into_stream())
            .and_then(|(stream, peer)| Ok((Arc::new(ServerConn::new(stream, peer.to_string())?), peer)));
        let (conn, peer) = match conn {
            Ok(conn) => conn,
            Err(e) => {
                errorf!("cannot process vmselect conns at {}: {}", ln.local_addr(), e);
                clock::sleep(Duration::from_secs(1));
                continue;
            }
        };
        // Accepted connections aren't logged, since `vmselect` re-establishes idle ones often.
        let Some(guard) = shared.conns.add(conn.socket().as_raw_fd(), peer) else { break };
        shared.open_conns.fetch_add(1, Ordering::Relaxed);
        let thread_shared = Arc::clone(shared);
        threads.retain(|t| !t.is_finished());
        // Kept until the guard is gone, also when the thread can't start.
        let _open_conn = Arc::clone(&conn);
        let thread = std::thread::Builder::new().name("vmselect-conn".to_owned()).spawn(move || {
            thread_shared.serve_conn(&conn);
            drop(guard);
            thread_shared.open_conns.fetch_sub(1, Ordering::Relaxed);
        });
        match thread {
            Ok(t) => threads.push(t),
            Err(e) => {
                shared.open_conns.fetch_sub(1, Ordering::Relaxed);
                errorf!("cannot start a thread for the vmselect connection: {}", e);
            }
        }
    }
    for t in threads {
        // A panic in a connection thread has already been reported by the panic hook.
        let _ = t.join();
    }
}

/// The server of `vmselect` requests.
pub struct Server {
    shared: Arc<Shared>,
    local_addr: SocketAddr,
    accept_thread: JoinHandle<()>,
}

impl Server {
    /// Starts serving `api` at `addr`.
    pub fn new(addr: &str, api: Box<dyn Api>, limits: Limits, disable_response_compression: bool) -> Result<Server> {
        let ln = TcpListener::new("vmselect", addr, false, None)
            .with_context(|| format!("unable to listen vmselectAddr {addr}"))?;
        let local_addr = ln.local_addr();
        let capacity = limits.max_concurrent_requests;
        let (limit_tx, limit_rx) = crossbeam_channel::bounded(capacity);
        metrics::register_gauge("vm_vmselect_concurrent_requests_capacity", move || capacity as f64);
        let current = limit_rx.clone();
        metrics::register_gauge("vm_vmselect_concurrent_requests_current", move || current.len() as f64);
        let open_conns = Arc::new(AtomicUsize::new(0));
        let conns = Arc::clone(&open_conns);
        metrics::register_gauge(&format!("vm_vmselect_conns{{addr={addr:?}}}"), move || {
            conns.load(Ordering::Relaxed) as f64
        });
        let shared = Arc::new(Shared {
            api,
            metrics: Metrics::new(addr),
            limits,
            disable_response_compression,
            limit_tx,
            limit_rx,
            conns: ConnsMap::new("vmselect"),
            open_conns,
            stopping: AtomicBool::new(false),
        });
        let thread_shared = Arc::clone(&shared);
        let accept_thread = std::thread::Builder::new()
            .name("vmselect-accept".to_owned())
            .spawn(move || {
                infof!("accepting vmselect conns at {}", ln.local_addr());
                accept_loop(&ln, &thread_shared);
            })
            .context("cannot start the thread accepting vmselect conns")?;
        Ok(Server { shared, local_addr, accept_thread })
    }

    /// The address the server listens at.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Stops the server. It doesn't use the API after the return.
    pub fn must_stop(self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        // Wakes the thread blocked in `accept`, which then closes the listener.
        let mut addr = self.local_addr;
        if addr.ip().is_unspecified() {
            addr.set_ip(match addr {
                SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
            });
        }
        while !self.accept_thread.is_finished() && TcpStream::connect(addr).is_err() {
            clock::sleep(Duration::from_millis(10));
        }
        self.shared.conns.close_all(Duration::ZERO);
        // A panic in the thread has already been reported by the panic hook.
        let _ = self.accept_thread.join();
    }
}
