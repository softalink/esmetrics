//! `client.go`: sending rows to `vmstorage`.
use std::io::Write;

use anyhow::{Context, Result, anyhow, bail, ensure};
use esm_encoding::zstd;
use esm_http::handshake::{BufferedConn, Conn, read_full};
use esm_protocol::protoparser::protoparserutil::VecPool;
use esm_runtime::clock;
use esm_storage::storage::ReadOnlyError;

use super::MAX_ERROR_MESSAGE_SIZE;
use crate::consts::{STORAGE_STATUS_ACK, STORAGE_STATUS_READ_ONLY};

/// The server doesn't know the version of the RPC. The client must close the connection then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcNotSupportedError;

impl std::fmt::Display for RpcNotSupportedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("rpcName is not supported by server")
    }
}

impl std::error::Error for RpcNotSupportedError {}

/// Compressed blocks.
static BUFFERS: VecPool<Vec<u8>> = VecPool::new();

/// The deadline for sending `size` bytes, and then for getting the response.
fn deadline(size: usize) -> Option<i64> {
    let seconds = (size as i64 / 300_000).max(60);
    Some(clock::monotonic_nanos().saturating_add(seconds.saturating_mul(1_000_000_000)))
}

fn send_data(mut bc: &BufferedConn, data: &[u8]) -> Result<()> {
    bc.write_all(&(data.len() as u64).to_be_bytes())
        .with_context(|| format!("cannot write data size {}", data.len()))?;
    bc.write_all(data).with_context(|| format!("cannot write data with size {}", data.len()))
}

fn flush(bc: &BufferedConn, size: usize) -> Result<()> {
    bc.flush().with_context(|| format!("cannot flush data with size {size}"))
}

/// Calls the RPC with the rows marshaled in `buf`, and waits until the server has received them.
///
/// The error may be [`ReadOnlyError`] or [`RpcNotSupportedError`].
pub fn send_rpc_request_to_conn(bc: &BufferedConn, rpc_name: &str, buf: &[u8], compress_level: i32) -> Result<()> {
    bc.set_write_deadline(deadline(buf.len())).context("cannot set write deadline")?;
    send_data(bc, rpc_name.as_bytes()).with_context(|| format!("cannot write rpcName {rpc_name:?}"))?;
    let mut compressed = BUFFERS.get();
    zstd::compress_level(&mut compressed, buf, compress_level);
    let size = compressed.len();
    let sent = send_data(bc, &compressed).with_context(|| format!("cannot write buf with size {size}"));
    BUFFERS.put(compressed);
    sent?;
    flush(bc, size)?;

    // Wait for the error message from vmstorage.
    // This guarantees that the message has been fully received by vmstorage.
    bc.set_read_deadline(deadline(buf.len())).context("cannot set read deadline for reading `ack` to vmstorage")?;
    let message = read_bytes(bc, MAX_ERROR_MESSAGE_SIZE).context("cannot read error message")?;
    let message = String::from_utf8_lossy(&message);
    if message.is_empty() {
        return Ok(());
    }
    if message == ReadOnlyError.to_string() {
        bail!(ReadOnlyError);
    }
    if message == RpcNotSupportedError.to_string() {
        bail!(RpcNotSupportedError);
    }
    Err(anyhow!("{message}"))
}

/// Sends the rows marshaled in `buf` in the format without RPC, and waits until the server has received them.
///
/// An empty `buf` must be sent too, since this checks the health of `vmstorage`.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/4870>
///
/// The error may be [`ReadOnlyError`].
pub fn send_to_conn(bc: &BufferedConn, buf: &[u8]) -> Result<()> {
    bc.set_write_deadline(deadline(buf.len())).context("cannot set write deadline")?;
    send_data(bc, buf).with_context(|| format!("cannot write tsBuf with size {}", buf.len()))?;
    flush(bc, buf.len())?;

    // Wait for `ack` from vmstorage.
    // This guarantees that the message has been fully received by vmstorage.
    bc.set_read_deadline(deadline(buf.len())).context("cannot set read deadline for reading `ack` to vmstorage")?;
    let mut ack = [0];
    let mut r = bc;
    read_full(&mut r, &mut ack).map_err(|(_, e)| anyhow!(e).context("cannot read `ack` from vmstorage"))?;
    match ack[0] {
        STORAGE_STATUS_ACK => Ok(()),
        STORAGE_STATUS_READ_ONLY => bail!(ReadOnlyError),
        ack => bail!("unexpected `ack` received from vmstorage; got {ack}; want 1 or 2"),
    }
}

/// Reads data prefixed with its size.
pub(super) fn read_bytes(mut bc: &BufferedConn, max_size: usize) -> Result<Vec<u8>> {
    let mut size = [0; 8];
    read_full(&mut bc, &mut size)
        .map_err(|(n, e)| anyhow!(e).context(format!("cannot read 8 bytes with data size; read only {n} bytes")))?;
    let size = u64::from_be_bytes(size);
    ensure!(size <= max_size as u64, "too big data size: {size}; it mustn't exceed {max_size} bytes");
    let mut data = vec![0; size as usize];
    read_full(&mut bc, &mut data)
        .map_err(|(n, e)| anyhow!(e).context(format!("cannot read data with size {size}; read only {n} bytes")))?;
    Ok(data)
}
