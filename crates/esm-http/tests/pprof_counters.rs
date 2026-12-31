//! Each pprof profile has its own request counter, as in Go.
use std::io::{Read, Write};
use std::net::TcpStream;

use esm_http::httpserver::{self, ServeOptions};

const ADDR: &str = "127.0.0.1:0";

fn get(address: std::net::SocketAddr, path: &str) -> String {
    let mut conn = TcpStream::connect(address).unwrap();
    write!(conn, "GET {path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    conn.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn pprof_requests_are_counted_per_profile() {
    httpserver::serve(&[ADDR.to_owned()], httpserver::handler(|_, _| false), ServeOptions::default());
    let address = httpserver::local_addr(ADDR).unwrap();
    for profile in ["cmdline", "profile", "symbol", "trace", "mutex", "heap", "goroutine"] {
        get(address, &format!("/debug/pprof/{profile}"));
    }
    let metrics = get(address, "/metrics");
    for (path, count) in
        [("", 7), ("cmdline", 1), ("profile", 1), ("symbol", 1), ("trace", 1), ("mutex", 1), ("default", 2)]
    {
        let line = format!("vm_http_requests_total{{path=\"/debug/pprof/{path}\"}} {count}\n");
        assert!(metrics.contains(&line), "missing {line:?}");
    }
    httpserver::stop(&[ADDR.to_owned()]).unwrap();
}
