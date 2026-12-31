use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

use super::*;

/// Serves canned responses, one per request, on as few connections as the client opens.
/// Returns the requests with the connection index.
fn serve(responses: Vec<String>) -> (String, JoinHandle<Vec<(usize, String)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        let mut responses = responses.into_iter();
        let mut connection = 0;
        while responses.len() > 0 {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            loop {
                let n = conn.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                requests.push((connection, String::from_utf8_lossy(&buf[..n]).into_owned()));
                let response = responses.next().unwrap();
                conn.write_all(response.as_bytes()).unwrap();
                if response.contains("Connection: close") || responses.len() == 0 {
                    break;
                }
            }
            connection += 1;
        }
        requests
    });
    (url, server)
}

fn ok(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}

#[test]
fn reuses_connections_and_decodes_bodies() {
    let chunked =
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    let (url, server) = serve(vec![ok("one"), chunked.to_owned(), ok("")]);
    let mut transport = Transport::default();
    transport.proxy = Proxy::None;
    let client = Client::new(Arc::new(transport));
    assert_eq!(client.get(&url).unwrap().bytes().unwrap(), b"one");
    assert_eq!(client.get(&url).unwrap().bytes().unwrap(), b"abc");
    let request = Request::new("POST", &url).unwrap().with_body(&b"data"[..]);
    assert_eq!(client.send(request).unwrap().bytes().unwrap(), b"");
    let requests = server.join().unwrap();
    assert!(requests.iter().all(|(c, _)| *c == 0), "{requests:?}");
    assert!(requests[0].1.contains("Accept-Encoding: gzip\r\n"));
    assert!(requests[2].1.contains("Content-Length: 4\r\n") && requests[2].1.ends_with("data"));
}

#[test]
fn decompresses_gzip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"zipped").unwrap();
        let gz = gz.finish().unwrap();
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.read(&mut [0; 4096]).unwrap();
        write!(conn, "HTTP/1.0 200 OK\r\nContent-Encoding: gzip\r\n\r\n").unwrap();
        conn.write_all(&gz).unwrap();
    });
    let response = Client::default().get(&url).unwrap();
    assert_eq!(response.content_length, None);
    assert_eq!(response.headers.get("Content-Encoding"), None);
    assert_eq!(response.bytes().unwrap(), b"zipped");
    server.join().unwrap();
}

#[test]
fn follows_redirects() {
    let redirect = |status: u16, location: &str| {
        format!("HTTP/1.1 {status} X\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
    };
    let (url, server) = serve(vec![redirect(302, "../c?d=1"), ok("moved")]);
    let mut request = Request::new("POST", &format!("{url}/a/b/x")).unwrap().with_body(&b"body"[..]);
    request.headers.set("Authorization", "Bearer t");
    assert_eq!(Client::default().send(request).unwrap().bytes().unwrap(), b"moved");
    let requests = server.join().unwrap();
    assert!(requests[1].1.starts_with("GET /a/c?d=1 HTTP/1.1\r\n"), "{requests:?}");
    assert!(requests[1].1.contains("Authorization: Bearer t"), "{requests:?}");

    let (url, server) = serve(vec![redirect(302, "/"); 10]);
    let err = Client::default().get(&url).unwrap_err();
    assert!(format!("{err:#}").contains("stopped after 10 redirects"), "{err:#}");
    server.join().unwrap();

    let (url, server) = serve(vec![redirect(307, "/other")]);
    let client = Client { follow_redirects: false, ..Client::default() };
    assert_eq!(client.get(&url).unwrap().status, 307);
    server.join().unwrap();
}

#[test]
fn times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let client = Client { timeout: Some(Duration::from_millis(200)), ..Client::default() };
    let start = Instant::now();
    let err = format!("{:#}", client.get(&url).unwrap_err());
    assert!(err.ends_with(": context deadline exceeded"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn uses_an_http_proxy() {
    let (url, server) = serve(vec![ok("via proxy")]);
    let mut proxy = Url::parse(&url).unwrap();
    proxy.user = Some(crate::url::Userinfo { username: "u".to_owned(), password: Some("p".to_owned()) });
    let mut transport = Transport::default();
    transport.proxy = Proxy::Url(proxy);
    let client = Client::new(Arc::new(transport));
    assert_eq!(client.get("http://target.invalid/x").unwrap().bytes().unwrap(), b"via proxy");
    let requests = server.join().unwrap();
    assert!(requests[0].1.starts_with("GET http://target.invalid/x HTTP/1.1\r\n"), "{requests:?}");
    assert!(requests[0].1.contains("Proxy-Authorization: Basic dTpw\r\n"), "{requests:?}");
}

#[test]
fn read_file_or_http_errors_report_the_length_of_the_body() {
    use std::io::{Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        assert!(conn.read(&mut [0; 4096]).unwrap() > 0);
        let response = "HTTP/1.1 403 Forbidden\r\nContent-Length: 11\r\nConnection: close\r\n\r\nS3CRET_BODY";
        conn.write_all(response.as_bytes()).unwrap();
    });
    let err = format!("{:#}", read_file_or_http(&url).unwrap_err());
    server.join().unwrap();
    assert!(err.contains("403") && !err.contains("S3CRET_BODY"), "{err}");
    assert!(err.contains("response: 11 bytes"), "{err}");
}

/// A `Proxy-Authorization` header of the request itself is meant for the destination, unless the proxy which reads the
/// request needs the header for its own credentials.
#[test]
fn proxy_authorization_of_the_request() {
    for (proxy_user, want) in [(None, "USER"), (Some(""), "USER"), (Some("u:p@"), "Basic dTpw")] {
        let (url, server) = serve(vec![ok("")]);
        let mut transport = Transport::default();
        transport.proxy = match proxy_user {
            None => Proxy::None,
            Some(user) => Proxy::Url(Url::parse(&url.replace("http://", &format!("http://{user}"))).unwrap()),
        };
        let mut request = Request::get(&url).unwrap();
        request.headers.set("Proxy-Authorization", "USER");
        Client::new(Arc::new(transport)).send(request).unwrap();
        let requests = server.join().unwrap();
        let got: Vec<&str> = requests[0].1.lines().filter_map(|l| l.strip_prefix("Proxy-Authorization: ")).collect();
        assert_eq!(got, [want], "{proxy_user:?}");
    }
}

/// It is dropped like `Authorization` when a redirect leads to another domain.
#[test]
fn redirects_drop_proxy_authorization_of_the_request() {
    for (host, is_kept) in [("127.0.0.1", true), ("localhost", false)] {
        let (target, target_server) = serve(vec![ok("")]);
        let target = target.replace("127.0.0.1", host);
        let (url, server) = serve(vec![format!("HTTP/1.1 302 X\r\nLocation: {target}/\r\nContent-Length: 0\r\n\r\n")]);
        let mut transport = Transport::default();
        transport.proxy = Proxy::None;
        let mut request = Request::get(&url).unwrap();
        request.headers.set("Authorization", "USER1");
        request.headers.set("Proxy-Authorization", "USER2");
        Client::new(Arc::new(transport)).send(request).unwrap();
        assert!(server.join().unwrap()[0].1.contains("Proxy-Authorization: USER2\r\n"));
        let redirected = target_server.join().unwrap();
        for header in ["\r\nAuthorization: USER1\r\n", "Proxy-Authorization: USER2\r\n"] {
            assert_eq!(redirected[0].1.contains(header), is_kept, "{host}: {redirected:?}");
        }
    }
}

/// The TLS server name and a `Host` header of the proxy settings are about the proxy. The request names the destination.
#[test]
fn proxy_settings_keep_the_host_of_the_destination() {
    use crate::promauth::{Options, TlsConfig};

    for host in ["", "explicit.invalid"] {
        let (url, server) = serve(vec![ok("")]);
        let tls_config = Some(TlsConfig { server_name: "proxy.invalid".to_owned(), ..TlsConfig::default() });
        let headers = vec!["Host: proxy2.invalid".to_owned(), "X-Token: T".to_owned()];
        let mut transport = Transport::default();
        transport.proxy = Proxy::Url(Url::parse(&url).unwrap());
        transport.proxy_auth =
            Some(Arc::new(Options { tls_config, headers, ..Options::default() }.new_config().unwrap()));
        let mut request = Request::get("http://target.invalid/x").unwrap();
        request.host = host.to_owned();
        Client::new(Arc::new(transport)).send(request).unwrap();
        let head = &server.join().unwrap()[0].1;
        let want = if host.is_empty() { "target.invalid" } else { host };
        assert!(head.starts_with(&format!("GET http://{want}/x HTTP/1.1\r\nHost: {want}\r\n")), "{head}");
        assert!(!head.contains("proxy") && head.contains("X-Token: T\r\n"), "{head}");
    }
}

/// Cancels a request to a server which answers with `response` and then stays silent.
fn cancel_exchange(response: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut request = Request::get(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let context = Cancellation::new();
    request.context = Some(context.clone());
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        assert!(conn.read(&mut [0; 4096]).unwrap() > 0);
        conn.write_all(response.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        context.cancel();
        // The client has closed the connection.
        assert_eq!(conn.read(&mut [0; 4096]).unwrap_or(0), 0);
    });
    let result = Client::default().send(request).and_then(|r| Ok(r.bytes()?));
    server.join().unwrap();
    format!("{:#}", result.unwrap_err())
}

#[test]
fn cancellation_interrupts_requests() {
    assert!(cancel_exchange("").ends_with(": context canceled"));
    assert_eq!(cancel_exchange("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc"), "context canceled");
    assert_eq!(cancel_exchange("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabc"), "context canceled");
    let mut request = Request::get("http://127.0.0.1:1/").unwrap();
    let context = Cancellation::new();
    context.cancel();
    request.context = Some(context);
    assert!(format!("{:#}", Client::default().send(request).unwrap_err()).ends_with(": context canceled"));
}
