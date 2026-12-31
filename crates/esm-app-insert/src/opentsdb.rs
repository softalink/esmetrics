//! `app/vminsert/opentsdb`: the telnet `put` protocol of OpenTSDB.
use std::io::Read;

use anyhow::Result;
use esm_protocol::protoparser::opentsdb::stream;

use crate::common::{At, insert_rows, protocol_metrics};

protocol_metrics!(METRICS, "opentsdb");

/// Inserts the data of a TCP connection or of a UDP packet.
///
/// See <http://opentsdb.net/docs/build/html/api_telnet/put.html>
pub(crate) fn insert_handler(at: At, r: &mut dyn Read) -> Result<()> {
    stream::parse(r, move |rows| insert_rows(at, &METRICS, rows, &[]))
}
