//! Ports of the tests which run whole requests, with their helpers.
mod backend;
mod body;
mod client;
mod jwt_config;
mod jwt_requests;
mod oidc;
mod requests;
mod sso;
mod target_url;
mod target_url_routing;
mod token;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use vm_http::headers::canonical_header_key;
use vm_http::httpserver::{Request, ResponseWriter};
use vm_http::netutil::dns::{MxRecord, Resolver, SrvRecord};
use vm_runtime::flagutil::Password;

use super::body::BufferSizes;
use super::proxy::{Gateway, Options};

pub(super) use backend::{Backend, BackendRequest, BackendResponse};
pub(super) use token::TokenTester;

/// The default options, which the tests change instead of the flags.
pub(super) fn options() -> Options {
    Options::from_flags()
}

pub(super) fn gateway(config: &str) -> Gateway {
    gateway_with(options(), config)
}

pub(super) fn gateway_with(options: Options, config: &str) -> Gateway {
    let gateway = Gateway::new(options);
    gateway.reload_auth_config_data(config.as_bytes().to_vec()).unwrap_or_else(|e| panic!("cannot load config: {e:#}"));
    gateway
}

/// Passes `r` to the gateway and returns what Go's `fakeResponseWriter` records.
pub(super) fn serve(gateway: &Gateway, r: &mut Request) -> String {
    let mut w = ResponseWriter::recorder();
    assert!(gateway.handle_with_internal_routes(&mut w, r), "unexpected false is returned from the handler");
    let mut out = String::new();
    if w.started() {
        out += &format!("statusCode={}\n", w.status());
        let mut headers: Vec<_> = w.headers().iter().map(|(k, v)| (canonical_header_key(k), v)).collect();
        headers.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, value) in headers {
            if !["Content-Length", "Content-Type", "Date", "X-Content-Type-Options"].contains(&name.as_str()) {
                out += &format!("{name}: {value}\n");
            }
        }
    }
    out + &String::from_utf8_lossy(w.body()).replace("\r\n", "\n")
}

/// A resolver with fixed answers. Unknown names fail.
#[derive(Default)]
pub(super) struct FakeResolver {
    pub srv: BTreeMap<&'static str, Vec<(&'static str, u16)>>,
    pub ips: BTreeMap<&'static str, Vec<&'static str>>,
}

impl Resolver for FakeResolver {
    fn lookup_srv(&self, name: &str) -> std::io::Result<Vec<SrvRecord>> {
        let records = self.srv.get(name);
        let records = records.ok_or_else(|| std::io::Error::other(format!("no srv results found for host: {name}")))?;
        let record =
            |&(target, port): &(&str, u16)| SrvRecord { target: target.to_owned(), port, priority: 0, weight: 0 };
        Ok(records.iter().map(record).collect())
    }

    fn lookup_ip(&self, host: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
        let ips = self.ips.get(host);
        let ips = ips.ok_or_else(|| std::io::Error::other(format!("no results found for host: {host}")))?;
        Ok(ips.iter().map(|ip| ip.parse().unwrap()).collect())
    }

    fn lookup_mx(&self, _: &str) -> std::io::Result<Vec<MxRecord>> {
        Ok(Vec::new())
    }
}
