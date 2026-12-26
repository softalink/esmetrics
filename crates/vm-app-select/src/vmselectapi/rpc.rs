//! The wire format of the RPC and the monitoring of the client during a request.
use std::io;

use anyhow::{Context as _, Result, bail, ensure};
use vm_encoding::encoding;
use vm_http::handshake::{BufferedConn, CANCEL_REQUEST_MARKER, Conn};
use vm_runtime::querytracer::Tracer;
use vm_runtime::{clock, errorf, warnf};
use vm_storage::storage::SearchQuery;
use vm_storage::storage::time::TimeRange;

use super::Context;
use super::conn::ServerConn;

/// The maximum size of a `SearchQuery` packet.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5154#issuecomment-1757216612>
const MAX_SEARCH_QUERY_SIZE: usize = 5 * 1024 * 1024;

/// The maximum size of an error message sent to the client.
const MAX_ERROR_MESSAGE_SIZE: usize = 64 * 1024;

/// Reads until `buf` is full or the stream ends, and returns the number of bytes read.
fn read_full(bc: &BufferedConn, buf: &mut [u8]) -> (usize, Option<io::Error>) {
    let mut n = 0;
    while n < buf.len() {
        match bc.read(&mut buf[n..]) {
            Ok(0) => {
                let msg = if n == 0 { "EOF" } else { "unexpected EOF" };
                return (n, Some(io::Error::new(io::ErrorKind::UnexpectedEof, msg)));
            }
            Ok(read) => n += read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return (n, Some(e)),
        }
    }
    (n, None)
}

/// The state of a connection, reused by its requests.
pub(super) struct RequestCtx<'a> {
    pub(super) conn: &'a ServerConn,
    pub(super) bc: &'a BufferedConn,
    pub(super) data_buf: Vec<u8>,
    pub(super) qt: Tracer,
    /// The timeout of the request in seconds.
    pub(super) timeout: u64,
    /// The deadline of the request as a unix timestamp in seconds.
    pub(super) deadline: u64,
}

impl<'a> RequestCtx<'a> {
    pub(super) fn new(conn: &'a ServerConn, bc: &'a BufferedConn) -> Self {
        Self { conn, bc, data_buf: Vec::new(), qt: Tracer::default(), timeout: 0, deadline: 0 }
    }

    fn read_array<const N: usize>(&self, what: &str) -> Result<[u8; N]> {
        let mut buf = [0; N];
        match read_full(self.bc, &mut buf).1 {
            None => Ok(buf),
            Some(e) => Err(anyhow::Error::new(e).context(format!("cannot read {what}"))),
        }
    }

    pub(super) fn read_u32(&self) -> Result<u32> {
        Ok(encoding::unmarshal_uint32(&self.read_array::<4>("uint32")?))
    }

    pub(super) fn read_u64(&self) -> Result<u64> {
        Ok(encoding::unmarshal_uint64(&self.read_array::<8>("uint64")?))
    }

    pub(super) fn read_i64(&self) -> Result<i64> {
        Ok(encoding::unmarshal_int64(&self.read_array::<8>("int64")?))
    }

    pub(super) fn read_bool(&self) -> Result<bool> {
        Ok(self.read_array::<1>("bool")?[0] != 0)
    }

    pub(super) fn read_byte(&self) -> Result<u8> {
        Ok(self.read_array::<1>("byte")?[0])
    }

    pub(super) fn read_limit(&self) -> Result<usize> {
        let n = self.read_u32().context("cannot read limit")?;
        Ok(n.min(i32::MAX as u32) as usize)
    }

    pub(super) fn read_account_id_project_id(&self) -> Result<(u32, u32)> {
        let account_id = self.read_u32().context("cannot read accountID")?;
        let project_id = self.read_u32().context("cannot read projectID")?;
        Ok((account_id, project_id))
    }

    pub(super) fn read_time_range(&self) -> Result<TimeRange> {
        let min_timestamp = self.read_u64().context("cannot read minTimestamp")? as i64;
        let max_timestamp = self.read_u64().context("cannot read maxTimestamp")? as i64;
        Ok(TimeRange { min_timestamp, max_timestamp })
    }

    /// Reads a length prefixed packet into `data_buf`. Returns false if the client has closed the
    /// connection instead of sending it.
    pub(super) fn read_packet_or_eof(&mut self, max_size: usize) -> Result<bool> {
        let mut size = [0; 8];
        let (n, err) = read_full(self.bc, &mut size);
        if let Some(e) = err {
            if n == 0 && e.kind() == io::ErrorKind::UnexpectedEof {
                return Ok(false);
            }
            return Err(anyhow::Error::new(e).context("cannot read data size"));
        }
        let size = encoding::unmarshal_uint64(&size);
        ensure!(size <= max_size as u64, "too big data size: {size}; it mustn't exceed {max_size} bytes");
        self.data_buf.clear();
        self.data_buf.resize(size as usize, 0);
        if let (n, Some(e)) = read_full(self.bc, &mut self.data_buf) {
            return Err(
                anyhow::Error::new(e).context(format!("cannot read data with size {size}: read only {n} bytes"))
            );
        }
        Ok(true)
    }

    pub(super) fn read_packet(&mut self, max_size: usize) -> Result<&[u8]> {
        if !self.read_packet_or_eof(max_size)? {
            bail!("EOF");
        }
        Ok(&self.data_buf)
    }

    pub(super) fn read_search_query(&mut self) -> Result<SearchQuery> {
        let data = self.read_packet(MAX_SEARCH_QUERY_SIZE).context("cannot read searchQuery")?;
        let (sq, tail) = SearchQuery::unmarshal(data).context("cannot unmarshal SearchQuery")?;
        ensure!(
            tail.is_empty(),
            "unexpected non-zero tail left after unmarshaling SearchQuery: (len={}) {:?}",
            tail.len(),
            String::from_utf8_lossy(tail)
        );
        Ok(sq)
    }

    fn write_all(&self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            match self.bc.write(data) {
                Ok(0) => bail!(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => bail!(e),
            }
        }
        Ok(())
    }

    pub(super) fn write_u64(&self, n: u64) -> Result<()> {
        self.write_all(&n.to_be_bytes()).with_context(|| format!("cannot write uint64 {n}"))
    }

    pub(super) fn write_bytes(&self, data: &[u8]) -> Result<()> {
        self.write_u64(data.len() as u64).context("cannot write data size")?;
        self.write_all(data).with_context(|| format!("cannot write data with size {}", data.len()))
    }

    /// Sends the empty error message which precedes a successful response, and ends lists.
    pub(super) fn write_empty(&self) -> Result<()> {
        self.write_bytes(b"").context("cannot send empty error message")
    }

    pub(super) fn write_error_message(&self, err: &anyhow::Error) -> Result<()> {
        let mut msg = format!("{err:#}");
        if err.downcast_ref() == Some(&super::ContextError::DeadlineExceeded) {
            msg = format!("cannot execute request in {} seconds: {msg}", self.timeout);
        }
        let msg = &msg.as_bytes()[..msg.len().min(MAX_ERROR_MESSAGE_SIZE)];
        self.write_bytes(msg)
            .with_context(|| format!("cannot send error message {:?} to client", String::from_utf8_lossy(msg)))
    }

    pub(super) fn flush(&self) -> Result<()> {
        self.bc.flush().context("cannot flush compressed buffers")
    }

    /// Runs `f` with a context which is canceled if the client closes or breaks the connection,
    /// or sends the cancel marker.
    pub(super) fn with_request_context<T>(&mut self, f: impl FnOnce(&mut Self, &Context) -> T) -> T {
        let ctx = Context::with_deadline(self.deadline);
        // The buffered data may hold the marker already.
        if let Err(e) = self.bc.set_read_deadline(None) {
            errorf!(
                "connMonitor: cannot set empty read deadline for the connection {:?}: {}",
                self.bc.remote_addr(),
                e
            );
        }
        let (conn, bc) = (self.conn, self.bc);
        let result = std::thread::scope(|s| {
            let monitor_ctx = ctx.clone();
            let monitor = std::thread::Builder::new()
                .name("vmselect-monitor".to_owned())
                .spawn_scoped(s, move || monitor(bc, &monitor_ctx));
            if let Err(e) = &monitor {
                errorf!("connMonitor: cannot start a thread: {}", e);
            }
            // Stops the monitor even if `f` panics, since the scope waits for it.
            let _interrupt = Interrupt(conn);
            f(self, &ctx)
        });
        conn.resume();
        result
    }

    /// Limits the time for reading the arguments of a request.
    pub(super) fn set_args_deadline(&self) -> Result<()> {
        let deadline = clock::monotonic_nanos() + 5_000_000_000;
        self.bc.set_read_deadline(Some(deadline)).context("cannot set read deadline for reading request args")
    }
}

struct Interrupt<'a>(&'a ServerConn);

impl Drop for Interrupt<'_> {
    fn drop(&mut self) {
        self.0.interrupt();
    }
}

fn monitor(bc: &BufferedConn, ctx: &Context) {
    // The marker is written by `vmselect` with its size.
    let mut buf = [0; CANCEL_REQUEST_MARKER.len() + 8];
    let (n, err) = read_full(bc, &mut buf);
    let is_stop = err
        .as_ref()
        .is_some_and(|e| e.kind() == io::ErrorKind::TimedOut || (n == 0 && e.kind() == io::ErrorKind::UnexpectedEof));
    if !is_stop {
        if let Some(e) = &err {
            errorf!("connMonitor: unexpected Read error for the connection {:?}: {}", bc.remote_addr(), e);
        }
        if n != buf.len() || buf[8..] != *CANCEL_REQUEST_MARKER.as_bytes() {
            warnf!(
                "connMonitor: unexpected non-empty read={:?} from remote addr: {}",
                String::from_utf8_lossy(&buf[..n]),
                bc.remote_addr()
            );
        }
    }
    ctx.cancel();
}
