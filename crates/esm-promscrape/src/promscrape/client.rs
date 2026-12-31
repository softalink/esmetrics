use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use esm_http::promauth::{BasicAuthConfig, Config as AuthConfig, Options, Secret, TlsConfig};
use esm_util::chunkedbuffer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::ScrapeWork;
use crate::client::Client;
use crate::discoveryutil;

trait Conn: Read + Write + Send {
    fn socket(&self) -> &TcpStream;
}

impl Conn for TcpStream {
    fn socket(&self) -> &TcpStream {
        self
    }
}

impl Conn for StreamOwned<ServerConnection, TcpStream> {
    fn socket(&self) -> &TcpStream {
        &self.sock
    }
}

fn server_config() -> Arc<ServerConfig> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/tls");
    let read = |file: &str| std::fs::read(format!("{dir}/{file}")).unwrap();
    let certs = rustls_pemfile::certs(&mut read("server.crt").as_slice()).collect::<Result<_, _>>().unwrap();
    let key = rustls_pemfile::private_key(&mut read("server.key").as_slice()).unwrap().unwrap();
    let builder =
        ServerConfig::builder_with_provider(esm_http::tls::provider()).with_safe_default_protocol_versions().unwrap();
    Arc::new(builder.with_no_client_auth().with_single_cert(certs, key).unwrap())
}

/// The head of an HTTP request.
fn read_head(conn: &mut dyn Conn) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if conn.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    String::from_utf8(head).ok()
}

fn header<'a>(head: &'a str, name: &str) -> &'a str {
    head.lines().filter_map(|l| l.split_once(": ")).find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
}

fn respond(conn: &mut dyn Conn, status: &str, body: &str) {
    let _ = write!(conn, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn check_basic_auth(conn: &mut dyn Conn, got: &str, ba: &BasicAuthConfig) -> bool {
    let password = ba.password.as_ref().map_or("", |s| &s.0);
    let token = base64::engine::general_purpose::STANDARD.encode(format!("{}:{password}", ba.username));
    let expected = format!("Basic {token}");
    if got != expected {
        respond(conn, "403 Forbidden", &format!("got header value={got:?}, want={expected:?}"));
        return false;
    }
    true
}

/// Serves each connection on a thread; returns `host:port`.
fn serve(tls: bool, handler: impl Fn(&mut dyn Conn, String) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let config = tls.then(server_config);
    let handler = Arc::new(handler);
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let socket = socket.unwrap();
            let (handler, config) = (Arc::clone(&handler), config.clone());
            std::thread::spawn(move || {
                let mut conn: Box<dyn Conn> = match config {
                    Some(config) => Box::new(StreamOwned::new(ServerConnection::new(config).unwrap(), socket)),
                    None => Box::new(socket),
                };
                if let Some(head) = read_head(conn.as_mut()) {
                    handler(conn.as_mut(), head);
                }
            });
        }
    });
    address
}

/// Copies both ways until one side closes, on one thread, as a TLS stream can't be split.
fn tunnel(client: &mut dyn Conn, server: &mut TcpStream) {
    let poll = Some(Duration::from_millis(2));
    client.socket().set_read_timeout(poll).unwrap();
    server.set_read_timeout(poll).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buf = [0; 16 << 10];
    let copy = |from: &mut dyn Read, to: &mut dyn Write, buf: &mut [u8]| match from.read(buf) {
        Ok(0) => false,
        Ok(n) => to.write_all(&buf[..n]).and_then(|()| to.flush()).is_ok(),
        Err(e) => matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
    };
    while Instant::now() < deadline && copy(client, server, &mut buf) && copy(server, client, &mut buf) {}
}

/// A forward proxy, passing the head of every request to `on_head`.
fn proxy(tls: bool, auth: Option<BasicAuthConfig>, on_head: impl Fn(&str) + Send + Sync + 'static) -> String {
    serve(tls, move |conn, head| {
        on_head(&head);
        if let Some(ba) = &auth
            && !check_basic_auth(conn, header(&head, "Proxy-Authorization"), ba)
        {
            return;
        }
        let mut words = head.split(' ');
        let (method, target) = (words.next().unwrap(), words.next().unwrap());
        if method == "CONNECT" {
            let mut server = TcpStream::connect(target).unwrap();
            conn.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            conn.flush().unwrap();
            tunnel(conn, &mut server);
            return;
        }
        let url = target.strip_prefix("http://").unwrap();
        let (host, path) = url.split_at(url.find('/').unwrap_or(url.len()));
        let mut server = TcpStream::connect(host).unwrap();
        let rest = head.split_once("\r\n").unwrap().1;
        let path = if path.is_empty() { "/" } else { path };
        write!(server, "{method} {path} HTTP/1.1\r\n{rest}").unwrap();
        let mut response = Vec::new();
        server.read_to_end(&mut response).unwrap();
        conn.write_all(&response).unwrap();
    })
}

fn auth_config(tls: bool, basic_auth: Option<BasicAuthConfig>) -> Arc<AuthConfig> {
    let tls_config = tls.then(|| TlsConfig { insecure_skip_verify: true, ..TlsConfig::default() });
    Arc::new(Options { basic_auth, tls_config, ..Options::default() }.new_config().unwrap())
}

#[test]
fn client_proxy_read_ok() {
    let f = |backend_tls: bool,
             proxy_tls: bool,
             backend_auth: Option<BasicAuthConfig>,
             proxy_auth: Option<BasicAuthConfig>| {
        let case = format!("backend_tls={backend_tls} proxy_tls={proxy_tls} {backend_auth:?} {proxy_auth:?}");
        let received = Arc::new(AtomicBool::new(false));
        let on_head = {
            let received = Arc::clone(&received);
            move |_: &str| received.store(true, Ordering::SeqCst)
        };
        let proxy_address = proxy(proxy_tls, proxy_auth.clone(), on_head);

        const RESPONSE: &str = "metric_name{key=\"value\"} 123\\n";
        let auth = backend_auth.clone();
        let backend = serve(backend_tls, move |conn, head| {
            if let Some(ba) = &auth
                && !check_basic_auth(conn, header(&head, "Authorization"), ba)
            {
                return;
            }
            respond(conn, "200 OK", RESPONSE);
        });

        let scheme = |tls: bool| if tls { "https" } else { "http" };
        let client = Client::new(Arc::new(ScrapeWork {
            scrape_url: format!("{}://{backend}", scheme(backend_tls)),
            proxy_url: Some(format!("{}://{proxy_address}", scheme(proxy_tls)).parse().unwrap()),
            // bump timeout for slow CIs
            scrape_timeout: Duration::from_secs(5),
            // force connection re-creating to avoid broken conns in slow CIs
            disable_keep_alive: true,
            auth_config: Some(auth_config(backend_tls, backend_auth)),
            proxy_auth_config: Some(auth_config(proxy_tls, proxy_auth)),
            max_scrape_size: 16000,
            disable_compression: true,
            ..ScrapeWork::default()
        }))
        .unwrap_or_else(|e| panic!("failed to create client: {e:#}; {case}"));

        let mut cb = chunkedbuffer::get();
        let gzipped = client.read_data(&mut cb).unwrap_or_else(|e| panic!("read_data: {e:#}; {case}"));
        assert!(!gzipped, "the response mustn't be gzipped; {case}");
        let mut got = Vec::new();
        cb.must_write_to(&mut got);
        assert!(received.load(Ordering::SeqCst), "proxy server didn't received request; {case}");
        assert_eq!(String::from_utf8_lossy(&got), RESPONSE, "{case}");
    };
    let backend = || {
        Some(BasicAuthConfig {
            username: "test".into(),
            password: Some(Secret("1234".into())),
            ..BasicAuthConfig::default()
        })
    };
    let proxy_user = || Some(BasicAuthConfig { username: "proxy-test".into(), ..BasicAuthConfig::default() });
    let proxy_password =
        || Some(BasicAuthConfig { password: Some(Secret("1234".into())), ..proxy_user().unwrap_or_default() });

    // no tls
    f(false, false, None, None);
    // both tls no auth
    f(true, true, None, None);
    // backend tls, proxy http no auth
    f(true, false, None, None);
    // backend http, proxy tls no auth
    f(false, true, None, None);

    // no tls with auth
    f(false, false, backend(), proxy_user());
    // proxy tls and auth
    f(false, true, backend(), proxy_user());
    // backend tls and auth
    f(true, false, backend(), proxy_user());
    // tls with auth
    f(true, true, backend(), proxy_user());

    // tls with backend auth
    f(true, true, backend(), None);
    // tls with proxy auth
    f(true, true, None, proxy_password());
    // proxy tls with backend auth
    f(false, true, backend(), None);
    // backend tls and proxy auth
    f(true, false, None, proxy_password());
}

#[test]
fn errors_hide_the_credentials_of_the_url() {
    let address = serve(false, |conn, _| respond(conn, "500 Internal Server Error", "boom"));
    for url in [
        format!("http://user:hunter1@{address}/metrics?authKey=hunter2"),
        "http://user:hunter1@127.0.0.1:1/metrics?authKey=hunter2".to_owned(),
    ] {
        let sw = ScrapeWork {
            scrape_url: url,
            scrape_timeout: Duration::from_secs(5),
            max_scrape_size: 1000,
            ..ScrapeWork::default()
        };
        let client = Client::new(Arc::new(sw)).unwrap();
        let err = format!("{:#}", client.read_data(&mut chunkedbuffer::get()).unwrap_err());
        assert!(!err.contains("hunter"), "{err}");
    }
}

/// The heads of the requests a server got.
type Heads = Arc<Mutex<Vec<String>>>;

fn record(heads: &Heads) -> impl Fn(&str) + Send + Sync + 'static {
    let heads = Arc::clone(heads);
    move |head| heads.lock().unwrap().push(head.to_owned())
}

/// A SOCKS5 proxy which connects every client to `backend`.
fn socks5_proxy(backend: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut greeting = [0; 2];
            conn.read_exact(&mut greeting).unwrap();
            conn.read_exact(&mut vec![0; usize::from(greeting[1])]).unwrap();
            conn.write_all(&[5, 0]).unwrap();
            // An IPv4 address and a port.
            conn.read_exact(&mut [0; 4 + 4 + 2]).unwrap();
            conn.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            let mut server = TcpStream::connect(&backend).unwrap();
            tunnel(&mut conn, &mut server);
        }
    });
    address
}

/// The credentials for the proxy must reach it, but never the destination. The proxy sees them in requests in
/// absolute form, which the test proxy forwards as they are, and in `CONNECT` requests. A `Proxy-Authorization` from the
/// `headers` of the config is for the destination.
#[test]
fn proxy_credentials_go_only_to_the_proxy() {
    let has_secrets = |head: &str| {
        let has = (head.contains("Proxy-Authorization: Bearer PROXY1\r\n"), head.contains("X-Token: PROXY2\r\n"));
        assert_eq!(has.0, has.1, "{head}");
        assert_eq!(has.0, head.contains("PROXY"), "{head}");
        has.0
    };
    let proxy_auth = || {
        let headers = vec!["X-Token: PROXY2".to_owned()];
        Arc::new(Options { bearer_token: "PROXY1".to_owned(), headers, ..Options::default() }.new_config().unwrap())
    };
    const USER_HEADER: &str = "Proxy-Authorization: USER";
    let user_auth = || {
        let tls_config = Some(TlsConfig { insecure_skip_verify: true, ..TlsConfig::default() });
        let headers = vec![USER_HEADER.to_owned()];
        Arc::new(Options { tls_config, headers, ..Options::default() }.new_config().unwrap())
    };
    for use_discovery in [false, true] {
        for (proxy_scheme, target_tls, redirect_host) in [
            ("http", false, None),
            ("http", true, None),
            ("http", false, Some("127.0.0.1")),
            ("http", false, Some("localhost")),
            ("socks5", false, None),
            ("socks5", true, None),
        ] {
            let redirect_to_tls = redirect_host.is_some();
            let case = format!("discovery={use_discovery} {proxy_scheme} tls={target_tls} redirect={redirect_host:?}");
            let (at_proxy, at_plain, at_tls) = (Heads::default(), Heads::default(), Heads::default());
            let on_tls = record(&at_tls);
            let tls = serve(true, move |conn, head| {
                on_tls(&head);
                respond(conn, "200 OK", "ok");
            });
            let on_plain = record(&at_plain);
            let moved = tls.replace("127.0.0.1", redirect_host.unwrap_or_default());
            let location = format!("302 Found\r\nLocation: https://{moved}/moved");
            let plain = serve(false, move |conn, head| {
                on_plain(&head);
                respond(conn, if redirect_to_tls { &location } else { "200 OK" }, "ok");
            });
            let (scheme, target) = if target_tls { ("https", &tls) } else { ("http", &plain) };
            let proxy_address = match proxy_scheme {
                "http" => proxy(false, None, record(&at_proxy)),
                _ => socks5_proxy(target.clone()),
            };
            let proxy_url = Some(format!("{proxy_scheme}://{proxy_address}").parse().unwrap());
            let auth = Some(user_auth());
            let url = format!("{scheme}://{target}");
            if use_discovery {
                let config = Default::default();
                let client = discoveryutil::Client::new(&url, auth, proxy_url, Some(proxy_auth()), &config).unwrap();
                assert_eq!(client.get_api_response("/x").unwrap_or_else(|e| panic!("{case}: {e:#}")), b"ok", "{case}");
            } else {
                let sw = ScrapeWork {
                    scrape_url: url,
                    proxy_url,
                    scrape_timeout: Duration::from_secs(5),
                    auth_config: auth,
                    proxy_auth_config: Some(proxy_auth()),
                    max_scrape_size: 1000,
                    ..ScrapeWork::default()
                };
                let client = Client::new(Arc::new(sw)).unwrap();
                client.read_data(&mut chunkedbuffer::get()).unwrap_or_else(|e| panic!("{case}: {e:#}"));
            }

            let at_proxy = at_proxy.lock().unwrap();
            assert_eq!(
                at_proxy.len(),
                if proxy_scheme == "http" { 1 + usize::from(redirect_to_tls) } else { 0 },
                "{case}"
            );
            assert!(at_proxy.iter().all(|head| has_secrets(head)), "{case}: {at_proxy:#?}");
            let at_tls = at_tls.lock().unwrap();
            assert_eq!(at_tls.len(), usize::from(target_tls || redirect_to_tls), "{case}");
            assert!(!at_tls.iter().any(|head| has_secrets(head)), "{case}: {at_tls:#?}");
            // Another domain doesn't get the header of the user.
            let for_user = redirect_host != Some("localhost");
            assert!(at_tls.iter().all(|head| head.contains(USER_HEADER) == for_user), "{case}: {at_tls:#?}");
            assert!(!at_proxy.iter().any(|head| head.contains(USER_HEADER)), "{case}: {at_proxy:#?}");
            // The plain requests through an HTTP proxy have what the proxy got.
            let at_plain = at_plain.lock().unwrap();
            assert_eq!(at_plain.len(), usize::from(!target_tls), "{case}");
            assert!(at_plain.iter().all(|head| has_secrets(head) == (proxy_scheme == "http")), "{case}: {at_plain:#?}");
            // There the header belongs to the proxy.
            let for_user = proxy_scheme != "http";
            assert!(at_plain.iter().all(|head| head.contains(USER_HEADER) == for_user), "{case}: {at_plain:#?}");
        }
    }
}

/// A plain HTTP target behind an HTTPS proxy redirects to HTTPS: each side has its own TLS settings. Only discovery
/// uses the ones of the API server for a proxy without any, as in Go.
#[test]
fn tls_settings_of_proxy_and_destination_are_separate() {
    let tls = serve(true, |conn, _| respond(conn, "200 OK", "ok"));
    let location = format!("302 Found\r\nLocation: https://{tls}/");
    let plain = serve(false, move |conn, _| respond(conn, &location, ""));
    for use_discovery in [false, true] {
        // Whether the self-signed certificates are trusted; `None` without a `proxy_tls_config`.
        for (trusts_target, trusts_proxy) in
            [(true, Some(true)), (true, Some(false)), (false, Some(true)), (true, None), (false, None)]
        {
            let at_proxy = Heads::default();
            let proxy_address = proxy(true, None, record(&at_proxy));
            let proxy_url = Some(format!("https://{proxy_address}").parse().unwrap());
            let config = |trusts: Option<bool>| {
                let tls_config = trusts.map(|t| TlsConfig { insecure_skip_verify: t, ..TlsConfig::default() });
                Some(Arc::new(Options { tls_config, ..Options::default() }.new_config().unwrap()))
            };
            let (auth, proxy_auth) = (config(Some(trusts_target)), config(trusts_proxy));
            let result = if use_discovery {
                let url = format!("http://{plain}");
                let client =
                    discoveryutil::Client::new(&url, auth, proxy_url, proxy_auth, &Default::default()).unwrap();
                client.get_api_response("/").map(|_| ())
            } else {
                let sw = ScrapeWork {
                    scrape_url: format!("http://{plain}"),
                    proxy_url,
                    scrape_timeout: Duration::from_secs(5),
                    auth_config: auth,
                    proxy_auth_config: proxy_auth,
                    max_scrape_size: 1000,
                    ..ScrapeWork::default()
                };
                Client::new(Arc::new(sw)).unwrap().read_data(&mut chunkedbuffer::get()).map(|_| ())
            };
            let case = format!("discovery={use_discovery} target={trusts_target} proxy={trusts_proxy:?}: {result:?}");
            let trusts_proxy = trusts_proxy.unwrap_or(use_discovery && trusts_target);
            assert_eq!(result.is_ok(), trusts_target && trusts_proxy, "{case}");
            // Without trust in the proxy nothing is sent; else the CONNECT for the redirect arrives, too.
            assert_eq!(at_proxy.lock().unwrap().len(), if trusts_proxy { 2 } else { 0 }, "{case}");
        }
    }
}
