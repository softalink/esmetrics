//! `lib/ingestserver/influx`.
use super::{InsertHandler, Server};

/// Starts TCP and UDP InfluxDB line protocol servers on `addr`.
pub fn must_start(addr: &str, use_proxy_protocol: bool, handler: InsertHandler) -> Server {
    Server::must_start("InfluxDB", "influx", addr, use_proxy_protocol, &handler)
}
