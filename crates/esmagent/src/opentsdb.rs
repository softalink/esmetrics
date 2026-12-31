//! `app/vmagent/opentsdb`: the telnet `put` protocol of OpenTSDB.
use std::io::Read;

use anyhow::Result;
use esm_protocol::protoparser::opentsdb::stream;

use crate::common::protocol_metrics;

protocol_metrics!(METRICS, "opentsdb");

/// Inserts the data of a TCP connection or of a UDP packet.
///
/// See <http://opentsdb.net/docs/build/html/api_telnet/put.html>
pub fn insert_handler(r: &mut dyn Read) -> Result<()> {
    stream::parse(r, |rows| METRICS.push_rows(None, rows, &[]))
}
