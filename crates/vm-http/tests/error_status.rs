//! An `ErrorWithStatusCode` from the parsers keeps its status in the HTTP layer.
use std::io::{self, Read};

use vm_http::httpserver::{self, Request, ResponseWriter};
use vm_protocol::writeconcurrencylimiter::ErrorWithStatusCode;

struct Overloaded;

impl Read for Overloaded {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        let err = ErrorWithStatusCode { err: anyhow::anyhow!("too many requests"), status_code: 503 };
        Err(io::Error::other(err))
    }
}

#[test]
fn parser_errors_keep_their_status() {
    let err =
        vm_protocol::protoparser::influx::stream::parse(Overloaded, "", false, "ms", "", |_, _| Ok(())).unwrap_err();
    let mut w = ResponseWriter::recorder();
    httpserver::errorf(&mut w, &mut Request::new("POST", "/write").unwrap(), &err);
    assert_eq!(w.status(), 503, "{err:#}");
    let mut w = ResponseWriter::recorder();
    httpserver::send_prometheus_error(&mut w, &Request::new("GET", "/").unwrap(), &err);
    assert_eq!(w.status(), 503, "{err:#}");
}

/// Linking both crates must not declare `-maxConcurrentInserts` twice.
#[test]
fn one_concurrency_limiter() {
    vm_http::writeconcurrencylimiter::dec_concurrency();
    vm_protocol::writeconcurrencylimiter::dec_concurrency();
    assert!(vm_runtime::flagutil::all_flags().contains_key("maxConcurrentInserts"));
}
