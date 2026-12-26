//! `lib/ingestserver/influx`.
use super::{InsertHandler, Server, must_start_lines};

/// Starts TCP and UDP InfluxDB line protocol servers on `addr`.
pub fn must_start(addr: &str, handler: InsertHandler) -> Server {
    must_start_lines("InfluxDB", "influx", addr, handler)
}
