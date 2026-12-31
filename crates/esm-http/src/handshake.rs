//! `lib/handshake`: the handshake of the cluster RPC connections.
mod buffered_conn;
mod conn;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::{clock, flag, infof};

pub use buffered_conn::BufferedConn;
pub use conn::{Conn, PipeConn, SocketConn, pipe};

flag!(
    RPC_HANDSHAKE_TIMEOUT: Duration,
    "rpc.handshakeTimeout",
    Duration::from_secs(5),
    "Timeout for RPC handshake between esinsert/esselect and esstorage. Increase this value if transient handshake failures occur. See https://docs.victoriametrics.com/victoriametrics/troubleshooting/#cluster-instability section for more details."
);

const VMINSERT_HELLO_LEGACY_VERSION: &str = "vminsert.02";
#[doc(hidden)]
pub const VMINSERT_HELLO: &str = "vminsert.03";
const VMSELECT_HELLO: &str = "vmselect.01";
const SUCCESS_RESPONSE: &str = "ok";

/// Sent by vmselect to vmstorage to terminate the execution of a query.
pub const CANCEL_REQUEST_MARKER: &str = "cancelRequestMarker";

/// The error of a connection closed before any byte of the hello, as TCP health checks do.
#[derive(Debug)]
struct TcpHealthcheck;

impl std::fmt::Display for TcpHealthcheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TCP health check connection – safe to ignore")
    }
}

impl std::error::Error for TcpHealthcheck {}

/// The peer closed the connection before any byte of a message (Go's `io.EOF`).
#[derive(Debug)]
struct Eof;

impl std::fmt::Display for Eof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EOF")
    }
}

impl std::error::Error for Eof {}

fn io_errors(err: &anyhow::Error) -> impl Iterator<Item = &io::Error> {
    err.chain().filter_map(|e| e.downcast_ref::<io::Error>())
}

/// Whether the peer closed the connection between two messages. This is `errors.Is(err, io.EOF)`.
pub fn is_eof(err: &anyhow::Error) -> bool {
    io_errors(err).any(|e| e.get_ref().is_some_and(|inner| inner.is::<Eof>()))
}

pub fn is_tcp_healthcheck(err: &anyhow::Error) -> bool {
    err.downcast_ref::<TcpHealthcheck>().is_some()
}

pub fn is_timeout_network_error(err: &anyhow::Error) -> bool {
    io_errors(err).any(|e| matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock))
}

/// Disconnects and timeouts of the client, which the server can't act upon.
pub fn is_client_network_error(err: &anyhow::Error) -> bool {
    io_errors(err).any(|e| e.kind() == io::ErrorKind::UnexpectedEof)
        || is_timeout_network_error(err)
        || crate::netutil::is_trivial_network_error(&format!("{err:#}"))
}

fn write_message(c: &dyn Conn, msg: &[u8]) -> Result<()> {
    let text = String::from_utf8_lossy(msg);
    let mut rest = msg;
    while !rest.is_empty() {
        let n = c.write(rest).with_context(|| format!("cannot write {text:?} to server"))?;
        rest = &rest[n..];
    }
    c.flush().with_context(|| format!("cannot flush {text:?} to server"))
}

/// `io.ReadFull`: fills `buf`, or returns the error and the number of bytes read before it.
///
/// [`is_eof`] tells whether the stream ended before the first byte.
pub fn read_full(r: &mut (impl io::Read + ?Sized), buf: &mut [u8]) -> Result<(), (usize, io::Error)> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) if n == 0 => return Err((0, io::Error::new(io::ErrorKind::UnexpectedEof, Eof))),
            Ok(0) => return Err((n, io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected EOF"))),
            Ok(read) => n += read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err((n, e)),
        }
    }
    Ok(())
}

fn read_data(c: &dyn Conn, len: usize) -> Result<Vec<u8>> {
    struct Reader<'a>(&'a dyn Conn);
    impl io::Read for Reader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    let mut data = vec![0; len];
    read_full(&mut Reader(c), &mut data).map_err(|(n, e)| {
        anyhow::Error::new(e).context(format!("cannot read message with size {len}; read only {n} bytes"))
    })?;
    Ok(data)
}

#[doc(hidden)]
pub fn read_message(c: &dyn Conn, msg: &str) -> Result<()> {
    let data = read_data(c, msg.len())?;
    if data != msg.as_bytes() {
        bail!("unexpected message obtained; got {:?}; want {msg:?}", String::from_utf8_lossy(&data));
    }
    Ok(())
}

fn write_is_compressed(c: &dyn Conn, is_compressed: bool) -> Result<()> {
    write_message(c, &[u8::from(is_compressed)])
}

fn read_is_compressed(c: &dyn Conn) -> Result<bool> {
    Ok(read_data(c, 1)?[0] != 0)
}

fn set_handshake_deadline(c: &dyn Conn) -> Result<()> {
    let timeout = i64::try_from(RPC_HANDSHAKE_TIMEOUT.get().as_nanos()).unwrap_or(i64::MAX);
    c.set_deadline(Some(clock::monotonic_nanos().saturating_add(timeout))).context("cannot set deadline")
}

/// A handshake on the given connection with the given compression level.
pub type Func = fn(Arc<dyn Conn>, i32) -> Result<BufferedConn>;

fn generic_client(c: Arc<dyn Conn>, msg: &str, compression_level: i32) -> Result<BufferedConn> {
    set_handshake_deadline(&*c)?;
    write_message(&*c, msg.as_bytes()).context("cannot write hello")?;
    read_message(&*c, SUCCESS_RESPONSE).context("cannot read success response after sending hello")?;
    write_is_compressed(&*c, compression_level > 0).context("cannot write isCompressed flag")?;
    read_message(&*c, SUCCESS_RESPONSE).context("cannot read success response on isCompressed")?;
    let remote_compressed = read_is_compressed(&*c).context("cannot read isCompressed flag")?;
    write_message(&*c, SUCCESS_RESPONSE.as_bytes()).context("cannot write success response on isCompressed")?;
    c.set_deadline(None).context("cannot reset deadline")?;
    BufferedConn::new(c, compression_level, remote_compressed)
}

fn generic_server(
    c: Arc<dyn Conn>,
    compression_level: i32,
    read_hello: impl FnOnce(&dyn Conn) -> Result<()>,
) -> Result<BufferedConn> {
    set_handshake_deadline(&*c)?;
    if let Err(err) = read_hello(&*c) {
        // Keeps the health check marker downcastable.
        return Err(if is_tcp_healthcheck(&err) { err } else { err.context("cannot read hello message ") });
    }
    let respond = || write_message(&*c, SUCCESS_RESPONSE.as_bytes());
    respond().context("cannot write success response on isCompressed")?;
    let remote_compressed = read_is_compressed(&*c).context("cannot read isCompressed flag")?;
    respond().context("cannot write success response on isCompressed")?;
    write_is_compressed(&*c, compression_level > 0).context("cannot write isCompressed flag")?;
    read_message(&*c, SUCCESS_RESPONSE).context("cannot read success response on isCompressed")?;
    c.set_deadline(None).context("cannot reset deadline")?;
    BufferedConn::new(c, compression_level, remote_compressed)
}

/// The vminsert client handshake, redialing for servers which only speak the legacy version.
///
/// `compression_level` only matters for those; `<= 0` means no compression.
pub fn vminsert_client_with_dialer(
    mut dial: impl FnMut() -> Result<Arc<dyn Conn>>,
    compression_level: i32,
) -> Result<BufferedConn> {
    let c = dial().context("dial error")?;
    let err = match esinsert_client(Arc::clone(&c), 0) {
        Ok(bc) => return Ok(bc),
        Err(err) => err,
    };
    c.close();
    // Fall back only if the server closed the connection instead of answering the hello.
    let text = format!("{err:#}");
    if !is_eof(&err) || !text.contains("cannot read success response after sending hello") {
        return Err(err);
    }
    let c = dial().context("dial error")?;
    let remote = c.remote_addr();
    let mut bc = generic_client(Arc::clone(&c), VMINSERT_HELLO_LEGACY_VERSION, compression_level).map_err(|e| {
        c.close();
        e.context("legacy handshake error")
    })?;
    bc.is_legacy = true;
    infof!("server={remote:?} doesn't support new RPC version, fallback to the legacy format");
    Ok(bc)
}

/// The vminsert client handshake.
pub fn esinsert_client(c: Arc<dyn Conn>, compression_level: i32) -> Result<BufferedConn> {
    generic_client(c, VMINSERT_HELLO, compression_level)
}

/// The vminsert client handshake with the given hello, for tests.
pub fn vminsert_client_with_hello(c: Arc<dyn Conn>, hello: &str, compression_level: i32) -> Result<BufferedConn> {
    generic_client(c, hello, compression_level)
}

/// The vminsert server handshake.
pub fn esinsert_server(c: Arc<dyn Conn>, compression_level: i32) -> Result<BufferedConn> {
    let mut rpc_supported = false;
    let remote = c.remote_addr();
    let mut bc = generic_server(c, compression_level, |c| {
        let hello = read_data(c, VMINSERT_HELLO.len())
            .map_err(|e| if is_eof(&e) { anyhow!(TcpHealthcheck) } else { e.context("cannot read hello") })?;
        rpc_supported = hello == VMINSERT_HELLO.as_bytes();
        if !rpc_supported {
            if hello != VMINSERT_HELLO_LEGACY_VERSION.as_bytes() {
                bail!(
                    "unexpected message obtained; got {:?}; want {VMINSERT_HELLO:?}",
                    String::from_utf8_lossy(&hello)
                );
            }
            infof!("client={remote:?} doesn't support new RPC version, fallback to the legacy format");
        }
        Ok(())
    })?;
    bc.is_legacy = !rpc_supported;
    Ok(bc)
}

/// A server knowing only the legacy vminsert hello, for tests.
pub fn vminsert_server_with_legacy_hello(c: Arc<dyn Conn>, compression_level: i32) -> Result<BufferedConn> {
    let mut bc = generic_server(c, compression_level, |c| read_message(c, VMINSERT_HELLO_LEGACY_VERSION))?;
    bc.is_legacy = true;
    Ok(bc)
}

/// The vmselect client handshake.
pub fn esselect_client(c: Arc<dyn Conn>, compression_level: i32) -> Result<BufferedConn> {
    generic_client(c, VMSELECT_HELLO, compression_level)
}

/// The vmselect server handshake.
pub fn esselect_server(c: Arc<dyn Conn>, compression_level: i32) -> Result<BufferedConn> {
    generic_server(c, compression_level, |c| {
        read_message(c, VMSELECT_HELLO).map_err(|e| if is_eof(&e) { anyhow!(TcpHealthcheck) } else { e })
    })
}

#[cfg(test)]
mod tests;
