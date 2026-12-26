//! The server with `-tls`, in its own binary because flags are process-wide.
use std::io::{Read, Write};
use std::sync::Arc;

use vm_http::client::{Client, Request, Transport};
use vm_http::httpserver::{self, ServeOptions};
use vm_http::tls::{CertPool, TlsConfig};

#[test]
fn serves_https() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tls");
    let flags = ["-tls".to_owned(), format!("-tlsCertFile={dir}/server.pem"), format!("-tlsKeyFile={dir}/server.key")];
    vm_runtime::envflag::parse_flags(flags).unwrap();
    let handler = httpserver::handler(|w, r| {
        let mut body = Vec::new();
        r.body.read_to_end(&mut body).unwrap();
        w.write_all(&body).unwrap();
        true
    });
    let addrs = ["127.0.0.1:0".to_owned()];
    httpserver::serve(&addrs, handler, ServeOptions::default());
    let url = format!("https://{}/echo", httpserver::local_addr(&addrs[0]).unwrap());

    let mut tls = TlsConfig::default();
    tls.root_cas = CertPool::from_pem(&std::fs::read(format!("{dir}/ca.pem")).unwrap()).map(Arc::new);
    let mut transport = Transport::default();
    transport.tls = Arc::new(tls);
    let client = Client::new(Arc::new(transport));
    // Bodies larger than the TLS and chunk buffers, twice over one connection.
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    for _ in 0..2 {
        let request = Request::new("POST", &url).unwrap().with_body(body.clone());
        let response = client.send(request).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.bytes().unwrap(), body);
    }
    httpserver::stop(&addrs).unwrap();
}
