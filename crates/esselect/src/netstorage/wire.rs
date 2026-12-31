//! The primitives of the RPC protocol.
use std::io::Write;

use anyhow::{Context, Result, anyhow, ensure};
use esm_encoding::encoding::{marshal_int64, unmarshal_uint64};
use esm_http::handshake::{BufferedConn, CANCEL_REQUEST_MARKER, Conn, read_full};
use esm_storage::storage::TenantToken;
use esm_storage::storage::time::TimeRange;

/// Appends the parts of a request to a buffer, which is sent as a whole.
#[derive(Default)]
pub(super) struct RequestWriter(Vec<u8>);

impl RequestWriter {
    pub(super) fn bytes(mut self, data: &[u8]) -> Self {
        self.0.extend_from_slice(&(data.len() as u64).to_be_bytes());
        self.0.extend_from_slice(data);
        self
    }

    pub(super) fn byte(mut self, b: u8) -> Self {
        self.0.push(b);
        self
    }

    pub(super) fn uint32(mut self, n: u32) -> Self {
        self.0.extend_from_slice(&n.to_be_bytes());
        self
    }

    pub(super) fn uint64(mut self, n: u64) -> Self {
        self.0.extend_from_slice(&n.to_be_bytes());
        self
    }

    pub(super) fn int64(mut self, n: i64) -> Self {
        marshal_int64(&mut self.0, n);
        self
    }

    /// Zero stands for no limit.
    pub(super) fn limit(self, limit: usize) -> Self {
        self.uint32(limit.min(i32::MAX as usize) as u32)
    }

    pub(super) fn tenant(self, tt: &TenantToken) -> Self {
        self.uint32(tt.account_id).uint32(tt.project_id)
    }

    /// `None` stands for all the tenants.
    pub(super) fn optional_tenant(self, tt: Option<&TenantToken>) -> Self {
        match tt {
            Some(tt) => self.byte(1).tenant(tt),
            None => self.byte(0),
        }
    }

    pub(super) fn time_range(self, tr: TimeRange) -> Self {
        self.uint64(tr.min_timestamp as u64).uint64(tr.max_timestamp as u64)
    }

    /// Leaves the data in the buffer of the connection.
    pub(super) fn write(self, mut bc: &BufferedConn) -> Result<()> {
        bc.write_all(&self.0).with_context(|| format!("cannot send {} bytes to conn", self.0.len()))
    }

    pub(super) fn send(self, bc: &BufferedConn) -> Result<()> {
        self.write(bc)?;
        Conn::flush(bc).context("cannot flush request to conn")
    }
}

/// Lets the node abort the request, so the connection can be used by the next one.
pub(super) fn send_cancel_request_marker(bc: &BufferedConn) -> Result<()> {
    let request = RequestWriter::default().bytes(CANCEL_REQUEST_MARKER.as_bytes());
    request.send(bc).context("cannot write request cancel marker")
}

/// Replaces `buf` with the next message of the node.
pub(super) fn read_bytes_to(mut bc: &BufferedConn, buf: &mut Vec<u8>, max_size: usize) -> Result<()> {
    let mut size = [0; 8];
    read_full(&mut bc, &mut size)
        .map_err(|(n, e)| anyhow!(e).context(format!("cannot read 8 bytes with data size; read only {n} bytes")))?;
    let size = unmarshal_uint64(&size);
    ensure!(size <= max_size as u64, "too big data size: {size}; it mustn't exceed {max_size} bytes");
    let size = size as usize;
    // Only the added part is zeroed.
    buf.resize(size, 0);
    read_full(&mut bc, buf)
        .map_err(|(n, e)| anyhow!(e).context(format!("cannot read data with size {size}; read only {n} bytes")))
}

pub(super) fn read_bytes(bc: &BufferedConn, max_size: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    read_bytes_to(bc, &mut buf, max_size)?;
    Ok(buf)
}

fn read_array<const N: usize>(mut bc: &BufferedConn, what: &str) -> Result<[u8; N]> {
    let mut buf = [0; N];
    read_full(&mut bc, &mut buf).map_err(|(_, e)| anyhow!(e).context(format!("cannot read {what}")))?;
    Ok(buf)
}

pub(super) fn read_uint64(bc: &BufferedConn) -> Result<u64> {
    Ok(unmarshal_uint64(&read_array::<8>(bc, "uint64")?))
}
