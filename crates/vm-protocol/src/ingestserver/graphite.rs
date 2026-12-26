//! `lib/ingestserver/graphite`.
use super::{InsertHandler, Server, must_start_lines};

/// Starts TCP and UDP Graphite servers on `addr`.
pub fn must_start(addr: &str, handler: InsertHandler) -> Server {
    must_start_lines("Graphite", "graphite", addr, handler)
}
