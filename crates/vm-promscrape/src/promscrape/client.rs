use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use vm_http::promauth::{BasicAuthConfig, Config as AuthConfig, Options, Secret, TlsConfig};
use vm_util::chunkedbuffer;

use crate::ScrapeWork;
use crate::client::Client;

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
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../vm-http/src/netutil");
    let read = |file: &str| std::fs::read(format!("{dir}/{file}")).unwrap();
    let certs = rustls_pemfile::certs(&mut read("testdata_test.crt").as_slice()).collect::<Result<_, _>>().unwrap();
    let key = rustls_pemfile::private_key(&mut read("testdata_test.key").as_slice()).unwrap().unwrap();
    let builder =
        ServerConfig::builder_with_provider(vm_http::tls::provider()).with_safe_default_protocol_versions().unwrap();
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

/// A forward proxy, recording whether it got a request.
fn proxy(tls: bool, auth: Option<BasicAuthConfig>, received: Arc<AtomicBool>) -> String {
    serve(tls, move |conn, head| {
        received.store(true, Ordering::SeqCst);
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
        let proxy_address = proxy(proxy_tls, proxy_auth.clone(), Arc::clone(&received));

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
