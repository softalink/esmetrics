//! `lib/ingestserver/graphite`.
use super::{InsertHandler, Server};

/// Starts TCP and UDP Graphite servers on `addr`.
pub fn must_start(addr: &str, use_proxy_protocol: bool, handler: InsertHandler) -> Server {
    Server::must_start("Graphite", "graphite", addr, use_proxy_protocol, &handler)
}
