use std::sync::Arc;

use super::super::flags::{TEST_FLAGS, TestFlags};
use super::*;
use esm_runtime::flagutil::{FlagValue, Password};

fn set_flags(f: impl FnOnce(&mut TestFlags)) {
    TEST_FLAGS.with_borrow_mut(f);
}

fn set_auth(username: &str, password: &str) {
    set_flags(|f| {
        f.auth_username = Some(username.to_owned());
        f.auth_password = Some(password.to_owned());
    });
}

fn request(method: &str, target: &str) -> Request {
    Request::new(method, target).unwrap()
}

fn state() -> ServerState {
    ServerState::new(Arc::new(|_: &mut ResponseWriter, _: &mut Request| false), false)
}

#[test]
fn get_quoted_remote_addr() {
    let f = |remote_addr: &str, forwarded: &str, expected: &str| {
        let mut req = request("GET", "/");
        req.remote_addr = remote_addr.to_owned();
        if !forwarded.is_empty() {
            req.headers.add("X-Forwarded-For", forwarded);
        }
        let addr = super::super::errors::get_quoted_remote_addr(&req);
        assert_eq!(addr, expected);
        // Verify that the addr can be unmarshaled as JSON string
        serde_json::from_str::<String>(&addr).unwrap();
    };
    f("1.2.3.4", "", r#""1.2.3.4""#);
    f("1.2.3.4", "foo.bar", r#""1.2.3.4, X-Forwarded-For: foo.bar""#);
    f("1.2\n\"3.4", "foo\nb\"ar", r#""1.2\n\"3.4, X-Forwarded-For: foo\nb\"ar""#);
}

#[test]
fn basic_auth_metrics() {
    let f = |user: &str, pass: &str, expected: u16| {
        let mut req = request("GET", "/metrics");
        req.set_basic_auth(user, pass);
        let mut w = ResponseWriter::recorder();
        check_basic_auth(&mut w, &req);
        assert_eq!(w.status(), expected, "{user}:{pass}");
    };
    set_auth("test", "pass");
    f("test", "pass", 200);
    f("test", "wrong", 401);
    f("wrong", "pass", 401);
    f("wrong", "wrong", 401);

    set_auth("", "");
    f("test", "pass", 200);
    f("test", "wrong", 200);
    f("wrong", "pass", 200);
    f("wrong", "wrong", 200);
}

#[test]
fn auth_key_metrics() {
    let password = |value: &str| {
        let mut p = Password::new("");
        p.set(value).unwrap();
        p
    };
    let with_auth_key = |key: &str, expected: u16| {
        let mut req = request("POST", "/metrics")
            .with_header("Content-Type", "application/x-www-form-urlencoded;param=value")
            .with_body(format!("authKey={key}"));
        let mut w = ResponseWriter::recorder();
        check_auth_flag(&mut w, &mut req, &password("rightKey"));
        assert_eq!(w.status(), expected, "{key}");
    };
    with_auth_key("rightKey", 200);
    with_auth_key("wrongKey", 401);

    let without_auth_key = |user: &str, pass: &str, expected: u16| {
        let mut req = request("GET", "/metrics");
        req.set_basic_auth(user, pass);
        let mut w = ResponseWriter::recorder();
        check_auth_flag(&mut w, &mut req, &password(""));
        assert_eq!(w.status(), expected, "{user}:{pass}");
    };
    set_auth("test", "pass");
    without_auth_key("test", "pass", 200);
    without_auth_key("test", "wrong", 401);
    without_auth_key("wrong", "pass", 401);
    without_auth_key("wrong", "wrong", 401);
}

#[test]
fn handler_wrapper_options_request() {
    let f = |cors_disabled: bool| {
        set_flags(|f| f.disable_cors = Some(cors_disabled));
        let want = if cors_disabled { "" } else { "*" };
        let mut req = request("OPTIONS", "/api/v1/query_range");
        let mut w = ResponseWriter::recorder();
        super::handler_wrapper(&mut w, &mut req, &|_, _| {
            panic!("request handler must not be called for OPTIONS requests")
        });
        assert_eq!(w.status(), 204);
        for h in ["Access-Control-Allow-Origin", "Access-Control-Allow-Headers"] {
            assert_eq!(w.headers().value(h), want, "{h}");
        }
    };
    // CORS disabled
    f(false);
    // CORS enabled
    f(true);
}

#[test]
fn handler_wrapper() {
    set_flags(|f| {
        f.hsts = Some("foo".to_owned());
        f.frame_options = Some("bar".to_owned());
        f.csp = Some("baz".to_owned());
    });
    let mut req = request("GET", "/health");
    let srv = state();
    let mut w = ResponseWriter::recorder();
    super::handler_wrapper(&mut w, &mut req, &|w, r| super::builtin_routes_handler(&srv, r, w, &|_, _| true));
    let h = w.headers();
    assert_eq!(h.value("Strict-Transport-Security"), "foo");
    assert_eq!(h.value("X-Frame-Options"), "bar");
    assert_eq!(h.value("Content-Security-Policy"), "baz");
    assert_eq!(h.value("X-Server-Hostname"), hostname());
}

#[test]
fn handler_wrapper_disable_server_hostname_header() {
    set_flags(|f| f.disable_server_hostname = Some(true));
    let mut req = request("GET", "/health");
    let srv = state();
    let mut w = ResponseWriter::recorder();
    super::handler_wrapper(&mut w, &mut req, &|w, r| super::builtin_routes_handler(&srv, r, w, &|_, _| true));
    assert_eq!(w.headers().value("X-Server-Hostname"), "");
}

#[test]
fn is_protected_by_auth_flag() {
    super::register_auth_key_protected_paths(|r| matches!(r.url.path.as_str(), "/-/reload" | "/internal/force_merge"));
    set_auth("test", "pass");

    let f = |path: &str, set_basic_auth: bool, expected_rh_called: bool| {
        let mut req = request("GET", path);
        if set_basic_auth {
            req.set_basic_auth("test", "pass");
        }
        let called = std::sync::atomic::AtomicBool::new(false);
        let mut w = ResponseWriter::recorder();
        builtin_routes_handler(&state(), &mut req, &mut w, &|w, _| {
            called.store(true, std::sync::atomic::Ordering::Relaxed);
            w.write_header(200);
            true
        });
        assert_eq!(called.into_inner(), expected_rh_called, "{path}");
        if !expected_rh_called {
            assert_eq!(w.status(), 401, "{path}");
        }
    };
    f("/-/reload", false, true);
    f("/-/reload/", false, false);
    f("/prometheus/-/reload", false, false);
    f("/internal/force_merge", false, true);

    f("/api/v1/query", false, false);
    f("/api/v1/query", true, true);
}

#[test]
fn csrf() {
    let f = |method: &str, headers: &[(&str, &str)], expected: u16| {
        let mut req = request(method, "/x");
        for (k, v) in headers {
            req.headers.add(k, v);
        }
        let mut w = ResponseWriter::recorder();
        assert_eq!(check_csrf(&mut w, &req), expected == 200);
        assert_eq!(w.status(), expected, "{method} {headers:?}");
    };
    f("GET", &[], 405);
    f("POST", &[], 200);
    f("POST", &[("Sec-Fetch-Site", "cross-site")], 403);
    f("POST", &[("Sec-Fetch-Site", "same-origin")], 200);
    f("POST", &[("Origin", "http://example.com")], 200);
    f("POST", &[("Origin", "http://evil.com")], 403);
}
