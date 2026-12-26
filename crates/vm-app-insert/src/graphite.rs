//! `app/vminsert/graphite`: the Graphite plaintext protocol.
use std::io::Read;

use anyhow::Result;
use vm_protocol::protoparser::graphite::stream;

use crate::common::{insert_rows, protocol_metrics};

protocol_metrics!(METRICS, "graphite");

/// Inserts the data of a TCP connection or of a UDP packet.
///
/// See <https://graphite.readthedocs.io/en/latest/feeding-carbon.html#the-plaintext-protocol>
pub(crate) fn insert_handler(r: &mut dyn Read) -> Result<()> {
    stream::parse(r, "", |rows| insert_rows(&METRICS, rows, &[]))
}
