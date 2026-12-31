//! `server.go`: accepting and serving the connections of `vminsert`.
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use esm_http::handshake::{self, BufferedConn, Conn, SocketConn, is_eof, read_full};
use esm_http::netutil::{TcpListener, report_conn_without_thread};
use esm_protocol::ingestserver::ConnsMap;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{clock, errorf, infof, warnf};
use esm_storage::storage::ReadOnlyError;

use super::{Api, MAX_ERROR_MESSAGE_SIZE, METRIC_METADATA_RPC_CALL, METRIC_ROWS_RPC_CALL, RpcNotSupportedError};
use crate::protoparser::clusternative::stream::{self, MetadataCallback, RowsCallback};

const MAX_RPC_NAME_SIZE: usize = 128;

/// The state shared by the threads of a [`Server`].
struct Shared {
    api: Arc<dyn Api>,
    write_rows: RowsCallback,
    write_metadata: MetadataCallback,
    handshake: handshake::Func,
    conns: Arc<ConnsMap>,
    stopping: AtomicBool,
    /// The open connections, which Go declares as a counter.
    open_conns: Arc<Counter>,
    conn_errors: Arc<Counter>,
}

impl Shared {
    fn new(api: Arc<dyn Api>, listener_name: &'static str, handshake: handshake::Func) -> Self {
        let rows_read = get_or_create_counter("vm_vminsert_metrics_read_total");
        let metadata_read = get_or_create_counter("vm_vminsert_metadata_read_total");
        let (rows_api, metadata_api) = (Arc::clone(&api), Arc::clone(&api));
        Self {
            api,
            write_rows: Arc::new(move |rows| {
                rows_read.add(rows.len() as u64);
                rows_api.write_rows(rows)
            }),
            write_metadata: Arc::new(move |rows| {
                metadata_read.add(rows.len() as u64);
                metadata_api.write_metadata(rows)
            }),
            handshake,
            conns: ConnsMap::new(listener_name),
            stopping: AtomicBool::new(false),
            open_conns: get_or_create_counter("vm_vminsert_conns"),
            conn_errors: get_or_create_counter("vm_vminsert_conn_errors_total"),
        }
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    fn serve_conn(&self, conn: Arc<SocketConn>) {
        let remote = conn.remote_addr();
        // Responses are never compressed, since vmstorage sends only small packets to vminsert.
        let bc = match (self.handshake)(conn, 0) {
            Ok(bc) => bc,
            Err(err) => {
                if !self.is_stopping() {
                    log_handshake_error(&remote, &err);
                }
                return;
            }
        };
        infof!("processing vminsert conn from {}", remote);
        let result = self.process_conn(&bc);
        // The connection is closed by `Server::must_stop` otherwise.
        if !self.is_stopping() {
            if let Err(err) = result {
                self.conn_errors.inc();
                errorf!("cannot process vminsert conn from {}: {:#}", remote, err);
            }
            infof!("closing vminsert conn from {}", remote);
        }
        bc.close();
    }

    fn process_conn(&self, bc: &BufferedConn) -> Result<()> {
        let mut ctx = RequestCtx::new(bc);
        loop {
            match self.process_request(&mut ctx) {
                Ok(()) => bc.flush().context("cannot flush compressed buffers")?,
                // The remote client gracefully closed the connection.
                Err(err) if is_eof(&err) => return Ok(()),
                Err(err) => return Err(err.context("cannot process vminsert request")),
            }
        }
    }

    fn process_request(&self, ctx: &mut RequestCtx<'_>) -> Result<()> {
        let is_read_only = || self.api.is_read_only();
        if ctx.bc.is_legacy {
            // Fall back to the previous API without RPC.
            return stream::parse(ctx.bc, &self.write_rows, &is_read_only);
        }
        // There is no deadline for the name, since idle connections may wait for it for long.
        let rpc_name = ctx.read_rpc_name().context("cannot read rpcName")?;
        let result = if rpc_name == METRIC_ROWS_RPC_CALL.versioned_name.as_bytes() {
            let result = stream::parse_block(ctx.bc, &self.write_rows, &is_read_only);
            respond(ctx, result, "writeRows")
        } else if rpc_name == METRIC_METADATA_RPC_CALL.versioned_name.as_bytes() {
            let result = stream::parse_metrics_metadata_block(ctx.bc, &self.write_metadata, &is_read_only);
            respond(ctx, result, "writeMetadata")
        } else {
            // The connection must be closed after the reply, since the client may write any data to it, which the server
            // doesn't know how to handle.
            ctx.write_error_message(&RpcNotSupportedError.into())
                .context("cannot write error message")
                .and_then(|()| bail!("unsupported rpcName: {}", Quoted(&String::from_utf8_lossy(&rpc_name))))
        };
        result.with_context(|| format!("cannot execute {}", Quoted(&String::from_utf8_lossy(&rpc_name))))
    }
}

/// Sends the error of the call to the client, or the empty message on success.
fn respond(ctx: &RequestCtx<'_>, result: Result<()>, what: &str) -> Result<()> {
    let Err(err) = result else { return ctx.write_string(b"") };
    if let Err(write_err) = ctx.write_error_message(&err) {
        return Err(err.context(format!("cannot write error message: {write_err:#}")));
    }
    if err.is::<ReadOnlyError>() {
        return Ok(());
    }
    Err(err.context(format!("cannot process {what}")))
}

fn log_handshake_error(remote: &str, err: &anyhow::Error) {
    if handshake::is_timeout_network_error(err) {
        warnf!(
            "cannot complete vminsert handshake due to network timeout error with client {:?}: {:#}. \
             If errors are transient and infrequent increase -rpc.handshakeTimeout and -vmstorageDialTimeout on client and server side. Check vminsert logs for errors",
            remote,
            err
        );
    } else if handshake::is_client_network_error(err) {
        warnf!(
            "cannot complete vminsert handshake due to network error with client {:?}: {:#}. \
             Check vminsert logs for errors",
            remote,
            err
        );
    } else if !handshake::is_tcp_healthcheck(err) {
        errorf!("cannot perform vminsert handshake with client {:?}: {:#}", remote, err);
    }
}

fn accept_loop(ln: &TcpListener, shared: &Arc<Shared>) {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    loop {
        let accepted = ln.accept();
        if shared.is_stopping() {
            break;
        }
        let accepted = match accepted {
            Ok(accepted) => accepted,
            Err(e) => {
                errorf!("cannot process vminsert conns at {}: {}", ln.local_addr(), e);
                clock::sleep(Duration::from_secs(1));
                continue;
            }
        };
        let Some(guard) = shared.conns.add(accepted.raw_fd(), accepted.peer_addr()) else { break };
        shared.open_conns.inc();
        let conn = Arc::new(accepted.into_socket_conn());
        // Keeps the descriptor open until the guard is gone when the thread can't start.
        let open_conn = Arc::clone(&conn);
        let thread_shared = Arc::clone(shared);
        threads.retain(|t| !t.is_finished());
        let thread = std::thread::Builder::new().name("vminsert-conn".to_owned()).spawn(move || {
            thread_shared.serve_conn(Arc::clone(&conn));
            // The guard refers to the descriptor of the connection.
            drop(guard);
            drop(conn);
            thread_shared.open_conns.dec();
        });
        match thread {
            Ok(t) => threads.push(t),
            Err(e) => {
                shared.open_conns.dec();
                report_conn_without_thread("the vminsert server", &e);
            }
        }
        drop(open_conn);
    }
    for t in threads {
        // A panic in a connection thread has already been reported by the panic hook.
        let _ = t.join();
    }
}

/// The server of `vminsert` requests.
pub struct Server {
    shared: Arc<Shared>,
    listener: Arc<TcpListener>,
    local_addr: SocketAddr,
    connection_timeout: Duration,
    accept_thread: JoinHandle<()>,
}

impl Server {
    /// Starts serving `api` at `addr`.
    ///
    /// The connections are closed gradually during `connection_timeout` when the server stops.
    pub fn new(
        addr: &str,
        connection_timeout: Duration,
        listener_name: &'static str,
        api: Arc<dyn Api>,
    ) -> Result<Self> {
        Self::with_handshake(addr, connection_timeout, listener_name, api, handshake::esinsert_server)
    }

    pub(super) fn with_handshake(
        addr: &str,
        connection_timeout: Duration,
        listener_name: &'static str,
        api: Arc<dyn Api>,
        handshake: handshake::Func,
    ) -> Result<Self> {
        let ln = TcpListener::new(listener_name, addr, false, None)
            .with_context(|| format!("unable to listen vminsertAddr {addr}"))?;
        let ln = Arc::new(ln);
        let local_addr = ln.local_addr();
        infof!("started TCP {} server at {}", listener_name, Quoted(&local_addr.to_string()));
        let shared = Arc::new(Shared::new(api, listener_name, handshake));
        let (listener, thread_shared) = (Arc::clone(&ln), Arc::clone(&shared));
        let accept_thread = std::thread::Builder::new()
            .name("vminsert-accept".to_owned())
            .spawn(move || {
                infof!("accepting vminsert conns at {}", local_addr);
                accept_loop(&ln, &thread_shared);
            })
            .context("cannot start the thread accepting vminsert conns")?;
        Ok(Self { shared, listener, local_addr, connection_timeout, accept_thread })
    }

    /// The address the server listens at.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Stops the server. It doesn't read from the connections after the return.
    ///
    /// The received blocks may still be processed by the unmarshal workers, so these must be stopped before the storage.
    pub fn must_stop(self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        self.listener.shutdown();
        self.shared.conns.close_all(self.connection_timeout);
        // A panic in the thread has already been reported by the panic hook.
        let _ = self.accept_thread.join();
    }
}

/// The requests of a connection.
pub struct RequestCtx<'a> {
    bc: &'a BufferedConn,
}

impl<'a> RequestCtx<'a> {
    pub fn new(bc: &'a BufferedConn) -> Self {
        Self { bc }
    }

    /// Reads the name of the RPC call.
    pub fn read_rpc_name(&mut self) -> Result<Vec<u8>> {
        let mut r = self.bc;
        let mut size = [0; 8];
        if let Err((_, e)) = read_full(&mut r, &mut size) {
            let err = anyhow!(e);
            return Err(if is_eof(&err) { err } else { err.context("cannot read data size") });
        }
        let size = u64::from_be_bytes(size);
        ensure!(
            size <= MAX_RPC_NAME_SIZE as u64,
            "too big data size: {size}; it mustn't exceed {MAX_RPC_NAME_SIZE} bytes"
        );
        let mut name = vec![0; size as usize];
        read_full(&mut r, &mut name)
            .map_err(|(n, e)| anyhow!(e).context(format!("cannot read data with size {size}; read only {n} bytes")))?;
        Ok(name)
    }

    /// Sends the error to the client.
    pub fn write_error_message(&self, err: &anyhow::Error) -> Result<()> {
        let message = format!("{err:#}");
        let message = &message.as_bytes()[..message.len().min(MAX_ERROR_MESSAGE_SIZE)];
        self.write_string(message)
            .with_context(|| format!("cannot send error message {:?} to client", String::from_utf8_lossy(message)))?;
        self.bc.flush()?;
        Ok(())
    }

    /// Writes the string with its size.
    pub fn write_string(&self, s: &[u8]) -> Result<()> {
        let mut w = self.bc;
        w.write_all(&(s.len() as u64).to_be_bytes()).context("cannot writeString: cannot write data size")?;
        w.write_all(s).with_context(|| format!("cannot writeString: cannot write data with size {}", s.len()))
    }
}
