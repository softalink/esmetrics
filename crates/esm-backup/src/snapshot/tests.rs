use std::io::Write;

use esm_http::httpserver::{self, ServeOptions};

use super::*;

/// Starts a server which answers requests for `path` with `response`, and returns its address and a stop function.
fn serve(path: &'static str, response: &'static str, snapshot: &'static str) -> (String, impl FnOnce()) {
    static NEXT_IP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
    // Servers are known by their address.
    let ip = NEXT_IP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let addrs = vec![format!("127.0.7.{ip}:0")];
    let handler = httpserver::handler(move |w, r| {
        assert_eq!(r.path(), path);
        assert_eq!(r.method, "POST");
        assert_eq!(r.form_value("snapshot"), snapshot);
        w.write_all(response.as_bytes()).unwrap();
        true
    });
    httpserver::serve(&addrs, handler, ServeOptions::default());
    let url = format!("http://{}", httpserver::local_addr(&addrs[0]).unwrap());
    (url, move || httpserver::stop(&addrs).unwrap())
}

#[test]
fn create_snapshot() {
    let (url, stop) = serve("/snapshot/create", r#"{"status":"ok","snapshot":"mysnapshot"}"#, "");
    let name = create(&Context::default(), &format!("{url}/snapshot/create")).unwrap();
    assert_eq!(name, "mysnapshot");
    stop();
}

#[test]
fn create_snapshot_failed() {
    let (url, stop) = serve("/snapshot/create", r#"{"status":"error","msg":"I am unwell"}"#, "");
    let err = create(&Context::default(), &format!("{url}/snapshot/create")).unwrap_err();
    assert_eq!(err.to_string(), r#"snapshot status: "error"; msg: "I am unwell""#);
    stop();
}

#[test]
fn delete_snapshot() {
    let (url, stop) = serve("/snapshot/delete", r#"{"status":"ok"}"#, "mysnapshot");
    delete(&Context::default(), &format!("{url}/snapshot/delete"), "mysnapshot").unwrap();
    stop();
}

#[test]
fn delete_snapshot_failed() {
    let (url, stop) = serve("/snapshot/delete", r#"{"status":"error", "msg":"failed to delete"}"#, "mysnapshot");
    let err = delete(&Context::default(), &format!("{url}/snapshot/delete"), "mysnapshot").unwrap_err();
    assert_eq!(err.to_string(), "failed to delete");
    stop();
}

#[test]
fn hides_credentials() {
    let url = Url::parse("http://user:pa%2Fss@host/create?authKey=topsecret&x=plain").unwrap();
    let f = |body: &str, status: u16| {
        let err = parse_response(&url, Response::new(status, body)).map(drop).unwrap_err();
        format!("{err:#}")
    };
    assert!(f("plain text", 500).ends_with(r#"response body: "plain text""#), "{}", f("plain text", 500));
    for body in ["got topsecret", "authKey=top%73ecret", "pa/ss", "user"] {
        for status in [200, 500] {
            let err = f(body, status);
            assert!(err.ends_with(" bytes") || err.contains(" bytes: "), "{err}");
            assert!(!["topsecret", "pa/ss", "pa%2Fss"].iter().any(|s| err.contains(s)), "{err}");
        }
    }
    let err = create(&Context::default(), "http://user:topsecret@ho st/").unwrap_err();
    assert!(!format!("{err:#}").contains("topsecret"), "{err:#}");
}

#[test]
fn stops_on_cancel() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/snapshot/create", listener.local_addr().unwrap());
    let ctx = Context::default();
    std::thread::scope(|s| {
        s.spawn(|| {
            let _conn = listener.accept().unwrap();
            ctx.cancel();
        });
        assert!(create(&ctx, &url).is_err());
    });
}
