//! `lib/consts`: the limits and constants of the protocol between `vminsert` and `vmstorage`.

/// The maximum packet size in bytes `vmstorage` accepts from `vminsert`.
/// It can't be reduced due to backwards compatibility.
pub const MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE: usize = 100 * 1024 * 1024;

/// The maximum packet size in bytes `vminsert` may send to `vmstorage`.
///
/// It is smaller than [`MAX_INSERT_PACKET_SIZE_FOR_VMSTORAGE`] in order to reduce the memory taken by buffers on both sides.
pub const MAX_INSERT_PACKET_SIZE_FOR_VMINSERT: usize = 30 * 1024 * 1024;

/// The lower limit for the size of the buffer per `vmstorage` node at `vminsert`, which is calculated from various factors.
/// Requests may be smaller if there is only a limited amount of data.
pub const MIN_INSERT_PACKET_SIZE_FOR_VMINSERT: usize = 1024 * 1024;

/// The response of `vmstorage` to a successfully received packet in the protocol without RPC.
pub const STORAGE_STATUS_ACK: u8 = 1;

/// The response of `vmstorage` in read-only mode in the protocol without RPC.
pub const STORAGE_STATUS_READ_ONLY: u8 = 2;
