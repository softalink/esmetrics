//! `lib/ingestserver/opentsdb`: telnet `put` and HTTP on one TCP port, and `put` over UDP.
use std::io::Read;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use vm_runtime::errorf;

use super::{InsertHandler, Server, counted_conn, opentsdbhttp};

/// Starts an OpenTSDB collector on `addr`.
pub fn must_start(addr: &str, telnet: InsertHandler, http: opentsdbhttp::HttpHandler) -> Server {
    let serve_telnet = counted_conn("OpenTSDB", "opentsdb", Arc::clone(&telnet));
    let serve_conn = Arc::new(move |c: TcpStream| {
        // The first byte tells a telnet `put` from an HTTP request.
        let mut first = [0; 1];
        let peeked = c
            .set_read_timeout(Some(Duration::from_secs(5)))
            .and_then(|()| (&c).read_exact(&mut first))
            .and_then(|()| c.set_read_timeout(None));
        if let Err(e) = peeked {
            errorf!("listenerSwitch: cannot read one byte from the underlying connection: {}", e);
            return;
        }
        let mut r = first.chain(&c);
        if first == *b"p" {
            serve_telnet(&mut r, &c);
        } else {
            opentsdbhttp::serve_conn(r, &c, &http);
        }
    });
    Server::must_start("OpenTSDB", "opentsdb", addr, serve_conn, telnet)
}
