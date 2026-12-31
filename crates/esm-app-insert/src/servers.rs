//! The ingestion servers with their own addresses: Graphite, InfluxDB and OpenTSDB.
use std::io::Read;
use std::sync::Arc;

use esm_protocol::ingestserver::{self, InsertHandler};
use esm_runtime::flag;

use crate::common::At;

flag!(GRAPHITE_LISTEN_ADDR: String, "graphiteListenAddr", String::new(),
    "TCP and UDP address to listen for Graphite plaintext data. Usually :2003 must be set. Doesn't work if empty. \
     See also -graphiteListenAddr.useProxyProtocol");
flag!(GRAPHITE_USE_PROXY_PROTOCOL: bool, "graphiteListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -graphiteListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(INFLUX_LISTEN_ADDR: String, "influxListenAddr", String::new(),
    "TCP and UDP address to listen for InfluxDB line protocol data. Usually :8089 must be set. Doesn't work if empty. \
     This flag isn't needed when ingesting data over HTTP - just send it to http://<victoriametrics>:8428/write . \
     See also -influxListenAddr.useProxyProtocol");
flag!(INFLUX_USE_PROXY_PROTOCOL: bool, "influxListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -influxListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(OPENTSDB_LISTEN_ADDR: String, "opentsdbListenAddr", String::new(),
    "TCP and UDP address to listen for OpenTSDB metrics. \
     Telnet put messages and HTTP /api/put messages are simultaneously served on TCP port. \
     Usually :4242 must be set. Doesn't work if empty. \
     See also -opentsdbListenAddr.useProxyProtocol");
flag!(OPENTSDB_USE_PROXY_PROTOCOL: bool, "opentsdbListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted at -opentsdbListenAddr . \
     See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");
flag!(OPENTSDB_HTTP_LISTEN_ADDR: String, "opentsdbHTTPListenAddr", String::new(),
    "TCP address to listen for OpenTSDB HTTP put requests. Usually :4242 must be set. Doesn't work if empty. \
     See also -opentsdbHTTPListenAddr.useProxyProtocol");
flag!(OPENTSDB_HTTP_USE_PROXY_PROTOCOL: bool, "opentsdbHTTPListenAddr.useProxyProtocol", false,
    "Whether to use proxy protocol for connections accepted \
     at -opentsdbHTTPListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt");

/// Stops a server.
pub(crate) type Stopper = Box<dyn FnOnce() + Send>;

/// Starts the servers at the configured addresses. Their data belongs to the tenant `at`.
pub(crate) fn start(at: At) -> Vec<Stopper> {
    let mut servers: Vec<Stopper> = Vec::new();
    let addr = GRAPHITE_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let s = ingestserver::graphite::must_start(
            addr,
            *GRAPHITE_USE_PROXY_PROTOCOL.get(),
            Arc::new(move |r: &mut dyn Read| crate::graphite::insert_handler(at, r)),
        );
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = INFLUX_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let s = ingestserver::influx::must_start(
            addr,
            *INFLUX_USE_PROXY_PROTOCOL.get(),
            Arc::new(move |r: &mut dyn Read| crate::influx::insert_handler_for_reader(at, r)),
        );
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = OPENTSDB_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let telnet: InsertHandler = Arc::new(move |r: &mut dyn Read| crate::opentsdb::insert_handler(at, r));
        let s = ingestserver::opentsdb::must_start(
            addr,
            *OPENTSDB_USE_PROXY_PROTOCOL.get(),
            &telnet,
            Arc::new(crate::opentsdbhttp::insert_handler),
        );
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = OPENTSDB_HTTP_LISTEN_ADDR.get();
    if !addr.is_empty() {
        let s = ingestserver::opentsdbhttp::must_start(
            addr,
            *OPENTSDB_HTTP_USE_PROXY_PROTOCOL.get(),
            Arc::new(crate::opentsdbhttp::insert_handler),
        );
        servers.push(Box::new(move || s.must_stop()));
    }
    servers
}
