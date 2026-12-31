//! Port of `lib/vmalertproxy`: forwarding requests to vmalert, like Go's
//! `httputil.ReverseProxy` for a single host.
use std::io::{self, Read, Write as _};

use esm_http::client::{self, RoundTripper};
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::url::{Url, Values};
use esm_runtime::{errorf, fatalf, redact, warnf};

/// The largest forwarded request body. Go streams bodies, this proxy holds them in memory.
const MAX_BODY_SIZE: u64 = 64 << 20;

/// Headers meaningful for a single connection only.
const HOP_HEADERS: [&str; 9] = [
    "Connection",
    "Proxy-Connection",
    "Keep-Alive",
    "Proxy-Authenticate",
    "Proxy-Authorization",
    "Te",
    "Trailer",
    "Transfer-Encoding",
    "Upgrade",
];

/// A proxy to the vmalert at `-vmalert.proxyURL`.
pub(crate) struct Proxy {
    target: Url,
}

/// Whether the header must not be forwarded, given the values of `Connection`.
fn is_hop_header(name: &str, connection: &[String]) -> bool {
    HOP_HEADERS.iter().any(|h| h.eq_ignore_ascii_case(name)) || connection.iter().any(|h| h.eq_ignore_ascii_case(name))
}

/// The names listed in the `Connection` headers.
fn connection_headers<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    values.flat_map(|v| v.split(',')).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()).collect()
}

fn join_with_slash(a: &str, b: &str) -> String {
    match (a.ends_with('/'), b.starts_with('/')) {
        (true, true) => format!("{a}{}", &b[1..]),
        (false, false) => format!("{a}/{b}"),
        _ => format!("{a}{b}"),
    }
}

impl Proxy {
    /// Returns `None` for an empty URL, and exits for an invalid one.
    pub(crate) fn new(proxy_url: &str) -> Option<Proxy> {
        if proxy_url.is_empty() {
            return None;
        }
        // The flag is secret, so neither its value nor the parse error is shown.
        let Ok(mut target) = Url::parse(proxy_url) else {
            fatalf!("cannot parse -vmalert.proxyURL: invalid URL");
        };
        // Go doesn't send the credentials of the URL.
        target.user = None;
        Some(Proxy { target })
    }

    /// The request to vmalert for `r`, whose path is replaced with `path`.
    fn outgoing(&self, r: &mut Request, path: &str) -> io::Result<client::Request> {
        let mut incoming = r.url.clone();
        if incoming.path != path {
            path.clone_into(&mut incoming.path);
            incoming.raw_path.clear();
        }
        let mut raw_query = r.url.raw_query.clone();
        // Grafana only supports alerts of the Prometheus type and queries vmalert directly, so
        // the datasource type has to be enforced here.
        // See https://github.com/VictoriaMetrics/victoriametrics-datasource/issues/59
        if r.header("User-Agent").starts_with("Grafana") {
            let mut q = Values::parse(&raw_query);
            q.set("datasource_type", "prometheus");
            raw_query = q.encode();
        }

        let mut url = self.target.clone();
        let joined = join_with_slash(&self.target.escaped_path(), &incoming.escaped_path());
        url.set_path(&joined).map_err(io::Error::other)?;
        url.raw_query = match (self.target.raw_query.as_str(), raw_query.as_str()) {
            ("", q) | (q, "") => q.to_owned(),
            (a, b) => format!("{a}&{b}"),
        };

        let mut req = client::Request::from_url(&r.method, url);
        let connection = connection_headers(r.headers.values("Connection"));
        for (name, value) in r.headers.iter() {
            if !is_hop_header(name, &connection) && !name.eq_ignore_ascii_case("Host") {
                req.headers.add(name, value);
            }
        }
        if r.headers.has_token("Te", "trailers") {
            req.headers.set("Te", "trailers");
        }
        if !r.headers.contains("User-Agent") {
            // Keeps the client from adding its own one.
            req.headers.set("User-Agent", "");
        }
        if let Ok(ip) = r.remote_addr.parse::<std::net::SocketAddr>() {
            let prior: Vec<&str> = r.headers.values("X-Forwarded-For").collect();
            let forwarded =
                if prior.is_empty() { ip.ip().to_string() } else { format!("{}, {}", prior.join(", "), ip.ip()) };
            req.headers.set("X-Forwarded-For", &forwarded);
        }

        let mut body = Vec::new();
        (&mut r.body).take(MAX_BODY_SIZE + 1).read_to_end(&mut body)?;
        if body.len() as u64 > MAX_BODY_SIZE {
            return Err(io::Error::other(format!("the request body exceeds {MAX_BODY_SIZE} bytes")));
        }
        if !body.is_empty() {
            req = req.with_body(body);
        }
        Ok(req)
    }

    /// Forwards the request for `path` and sends back the response.
    pub(crate) fn handle(&self, w: &mut ResponseWriter, r: &mut Request, path: &str) {
        let response = self
            .outgoing(r, path)
            .map_err(anyhow::Error::from)
            .and_then(|req| client::default_transport().round_trip(&req));
        let mut response = match response {
            Ok(response) => response,
            Err(err) => {
                warnf!("http: proxy error: {}", redact::url(&format!("{err:#}")));
                w.write_header(502);
                return;
            }
        };
        let connection = connection_headers(response.headers.values("Connection"));
        for (name, value) in response.headers.iter() {
            if !is_hop_header(name, &connection) && !name.eq_ignore_ascii_case("Content-Length") {
                w.headers_mut().add(name, value);
            }
        }
        w.write_header(response.status);
        let mut buf = [0; 32 * 1024];
        loop {
            match response.body.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    // The client is gone.
                    if w.write_all(&buf[..n]).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    errorf!("httputil: ReverseProxy read error during body copy: {}", e);
                    // The response is incomplete, so the client must notice it.
                    w.abort();
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outgoing(proxy: &str, r: &mut Request, path: &str) -> client::Request {
        Proxy::new(proxy).unwrap().outgoing(r, path).unwrap()
    }

    #[test]
    fn rewrites_the_request_like_go() {
        let mut r = Request::new("GET", "/prometheus/api/v1/rules?a=b")
            .unwrap()
            .with_header("Connection", "X-Hop")
            .with_header("X-Hop", "1")
            .with_header("Keep-Alive", "1")
            .with_header("X-Forwarded-For", "9.9.9.9");
        let req = outgoing("http://user:pass@vmalert:8880/base/?x=1", &mut r, "/api/v1/rules");
        assert_eq!(req.url.host, "vmalert:8880");
        // The credentials of the flag aren't sent, as in Go.
        assert_eq!(req.url.user, None);
        assert_eq!(req.url.request_uri(), "/base/api/v1/rules?x=1&a=b");
        assert!(!req.headers.contains("X-Hop") && !req.headers.contains("Keep-Alive"));
        assert_eq!(req.headers.value("X-Forwarded-For"), "9.9.9.9, 192.0.2.1");
        assert_eq!(req.headers.value("User-Agent"), "");
        assert!(req.body.is_none());
    }

    #[test]
    fn forces_the_datasource_type_for_grafana() {
        let mut r = Request::new("POST", "/api/v1/alerts?z=1&b=2")
            .unwrap()
            .with_header("User-Agent", "Grafana/1")
            .with_body("k=v");
        let req = outgoing("http://vmalert", &mut r, "/api/v1/alerts");
        assert_eq!(req.url.request_uri(), "/api/v1/alerts?b=2&datasource_type=prometheus&z=1");
        assert_eq!(req.body.as_deref(), Some(&b"k=v"[..]));
    }

    #[test]
    fn no_proxy_without_url() {
        assert!(Proxy::new("").is_none());
    }
}
