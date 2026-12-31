//! Ports of `oidc_test.go` and of the OIDC tests in `main_test.go`.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use esm_http::client::Client;
use esm_runtime::clock;
use serde_json::{Value, json};

use super::super::oidc::{self, OIDC_HTTP_CLIENT, OidcProviderMetadata};
use super::super::sso::SSO_COOKIE_NAME;
use super::*;

fn exp(offset: i64) -> i64 {
    i64::try_from(clock::now_secs()).unwrap() + offset
}

#[test]
fn validate_id_token() {
    let jt = TokenTester::new();
    let issuer = "https://idp.example.com";
    let client_id = "my-client";
    let nonce = "test-nonce";
    let metadata = OidcProviderMetadata {
        issuer: issuer.to_owned(),
        authorization_endpoint: String::new(),
        token_endpoint: String::new(),
        verifier_pool: Arc::new(jt.verifier_pool()),
    };
    let token = |iss: &str, aud: &str, nonce: &str, exp: i64, is_valid: bool| {
        jt.token(&json!({"iss": iss, "aud": aud, "nonce": nonce, "exp": exp}), is_valid)
    };
    let f = |token: &str, client_id: &str, nonce: &str, expected: &str| {
        let err = oidc::validate_id_token(token, &metadata, client_id, nonce).unwrap_err();
        assert!(format!("{err:#}").contains(expected), "expected {expected:?} error; got {err:#}");
    };

    // valid token
    let expires_at = exp(3600);
    let valid = token(issuer, client_id, nonce, expires_at, true);
    assert_eq!(oidc::validate_id_token(&valid, &metadata, client_id, nonce).unwrap(), expires_at);

    // invalid signature
    f(&token(issuer, client_id, nonce, exp(3600), false), client_id, nonce, "signature verification failed");

    // expired token
    f(&token(issuer, client_id, nonce, exp(-3600), true), client_id, nonce, "expired");

    // wrong issuer
    f(&token("https://evil.com", client_id, nonce, exp(3600), true), client_id, nonce, "issuer mismatch");

    // wrong audience
    f(&token(issuer, "wrong-client", nonce, exp(3600), true), client_id, nonce, "audience mismatch");

    // wrong nonce
    f(&token(issuer, client_id, "wrong-nonce", exp(3600), true), client_id, nonce, "nonce mismatch");

    // client_id with regex metacharacters must be compared literally
    f(&token(issuer, "anything", nonce, exp(3600), true), ".*", nonce, "audience mismatch");

    // nonce with regex metacharacters must be compared literally
    f(&token(issuer, client_id, "anything", exp(3600), true), client_id, ".*", "nonce mismatch");
}

#[test]
fn oidc_http_client_redirect() {
    let client: &Client = &OIDC_HTTP_CLIENT;
    let redirect =
        |location: String| BackendResponse { headers: vec![("Location", location)], ..BackendResponse::status(302) };

    // same-host redirect must succeed
    let srv = Backend::start(move |r| match r.target.as_str() {
        "/final" => BackendResponse::status(200),
        _ => redirect("/final".to_owned()),
    });
    assert_eq!(client.get(&format!("{}/start", srv.url())).unwrap().status, 200);

    // cross-host redirect must be blocked
    let evil_requested = Arc::new(AtomicBool::new(false));
    let evil = Backend::start({
        let evil_requested = Arc::clone(&evil_requested);
        move |_| {
            evil_requested.store(true, Ordering::SeqCst);
            BackendResponse::status(200)
        }
    });
    let evil_url = format!("{}/evil", evil.url());
    let srv = Backend::start(move |_| redirect(evil_url.clone()));
    let err = client.get(&format!("{}/start", srv.url())).unwrap_err();
    assert!(format!("{err:#}").contains("is not allowed"), "{err:#}");
    assert!(!evil_requested.load(Ordering::SeqCst), "request must not reach the evil server");

    // too many same-host redirects must be stopped
    let srv = Backend::start(move |_| redirect("/loop".to_owned()));
    let err = client.get(&format!("{}/start", srv.url())).unwrap_err();
    assert!(format!("{err:#}").contains("stopped after 10 redirects"), "{err:#}");
}

/// An identity provider whose keys can be made unavailable, and which returns `token` for any code.
fn identity_provider(
    jt: &TokenTester,
    is_ok: &Arc<AtomicBool>,
    token: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Backend {
    let jwks = jt.jwks("test-key-id");
    let is_ok = Arc::clone(is_ok);
    Backend::start(move |r| {
        let url = format!("http://{}", r.host);
        match r.target.as_str() {
            "/.well-known/openid-configuration" => BackendResponse::text(
                json!({
                    "issuer": url,
                    "jwks_uri": format!("{url}/jwks"),
                    "authorization_endpoint": format!("{url}/auth"),
                    "token_endpoint": format!("{url}/token"),
                })
                .to_string(),
            ),
            "/jwks" if is_ok.load(Ordering::SeqCst) => BackendResponse::text(jwks.clone()),
            "/jwks" => BackendResponse::status(500),
            "/token" => BackendResponse::text(json!({"id_token": token(&url)}).to_string()),
            _ => BackendResponse::status(404),
        }
    })
}

#[test]
fn oidc_request_handler() {
    let jt = TokenTester::new();
    let is_ok = Arc::new(AtomicBool::new(true));
    let idp = identity_provider(&jt, &is_ok, |_| String::new());
    let token = jt.token_with_header(
        &json!({"iss": idp.url(), "kid": "test-key-id"}),
        &json!({"exp": exp(60), "iss": idp.url(), "vm_access": {}}),
        true,
    );
    let backend = Backend::start(|_| BackendResponse::status(200));

    let f = |expected: &str| {
        let config = format!(
            "
users:
- jwt:
    oidc:
      issuer: {}
  url_prefix: {}/
",
            idp.url(),
            backend.url()
        );
        let r = Request::new("GET", "http://some-host.com/api/v1/query").unwrap();
        let mut r = r.with_header("Authorization", &format!("Bearer {token}"));
        assert_eq!(serve(&gateway(&config), &mut r), expected);
    };

    // successful
    f("statusCode=200\n");

    is_ok.store(false, Ordering::SeqCst);
    // OIDC server error
    f("statusCode=401\nUnauthorized\n");
}

#[test]
fn sso_cookie_is_not_matched_against_static_users() {
    let idp = Backend::start(|_| BackendResponse::status(404));
    let calls = Arc::new(AtomicUsize::new(0));
    let backend = Backend::start({
        let calls = Arc::clone(&calls);
        move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            BackendResponse::status(200)
        }
    });
    let gateway = gateway(&format!(
        r#"
users:
- bearer_token: secret-token
  url_prefix: {}/
sso:
- src_host: some-host.com
  oidc:
    issuer: {}
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        backend.url(),
        idp.url()
    ));

    let f = |method: &str, header: (&str, &str), expected_status: u16, expected_calls: usize| {
        calls.store(0, Ordering::SeqCst);
        let r = Request::new(method, "http://some-host.com/api/v1/query").unwrap();
        let mut r = r.with_header(header.0, header.1);
        let mut w = ResponseWriter::recorder();
        assert!(gateway.handle_with_internal_routes(&mut w, &mut r));
        let body = String::from_utf8_lossy(w.body()).into_owned();
        assert_eq!(w.status(), expected_status, "{body}");
        assert_eq!(calls.load(Ordering::SeqCst), expected_calls, "unexpected number of backend calls");
        body
    };
    let cookie = &format!("{SSO_COOKIE_NAME}=secret-token");

    // the bearer token passed via Authorization header is accepted
    f("GET", ("Authorization", "Bearer secret-token"), 200, 1);

    // the bearer token passed via SSO cookie isn't accepted, so the SSO login page with "Access Denied" is shown
    assert!(f("GET", ("Cookie", cookie), 403, 0).contains("Access Denied"));

    // the bearer token passed via SSO cookie isn't accepted for non-GET requests, which cannot be served with the SSO login page
    f("POST", ("Cookie", cookie), 401, 0);
}

/// Not in Go: the whole login, from the page to the first proxied request.
#[test]
fn sso_login() {
    let jt = TokenTester::new();
    let is_ok = Arc::new(AtomicBool::new(true));
    let nonce_hash = Arc::new(parking_lot::Mutex::new(String::new()));
    let idp = identity_provider(&jt, &is_ok, {
        let (jt, nonce_hash) = (TokenTester::new(), Arc::clone(&nonce_hash));
        move |url| {
            let body =
                json!({"iss": url, "aud": "my-client", "nonce": *nonce_hash.lock(), "exp": exp(3600), "vm_access": {}});
            jt.token_with_header(&json!({"kid": "test-key-id"}), &body, true)
        }
    });
    let backend = Backend::start(|r| BackendResponse::text(format!("token: {}", r.header("X-Token").len())));
    let gateway = gateway(&format!(
        r#"
users:
- jwt:
    oidc:
      issuer: {idp}
    proxy_cookie_authorization_token: X-Token
  url_prefix: {}/
sso:
- src_host: some-host.com
  oidc:
    issuer: {idp}
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        backend.url(),
        idp = idp.url()
    ));
    let get = |target: &str, cookie: &str| {
        let mut r =
            Request::new("GET", &format!("http://some-host.com{target}")).unwrap().with_header("Cookie", cookie);
        let mut w = ResponseWriter::recorder();
        assert!(gateway.handle_with_internal_routes(&mut w, &mut r));
        w
    };
    let set_cookie = |w: &ResponseWriter, name: &str| {
        let cookie = w.headers().values("Set-Cookie").find(|c| c.starts_with(&format!("{name}="))).unwrap();
        cookie.split(';').next().unwrap().to_owned()
    };

    let w = get("/graph?a=<b", "");
    assert_eq!(w.status(), 401);
    let page = String::from_utf8_lossy(w.body()).into_owned();
    assert!(page.contains(r#"<a href="/_vmauth/sso/start?redirect=%2Fgraph%3Fa%3D%3Cb">"#), "{page}");

    let w = get("/_vmauth/sso/start?redirect=/graph%3Fa%3Db", "");
    assert_eq!(w.status(), 302);
    let location = esm_http::url::Url::parse(w.headers().value("Location")).unwrap();
    let query = location.query();
    assert_eq!(query.get("redirect_uri"), "https://some-host.com/_vmauth/sso/callback");
    *nonce_hash.lock() = query.get("nonce").to_owned();
    let csrf = set_cookie(&w, "_vmauth_sso_csrf");
    let callback = format!("/_vmauth/sso/callback?code=abc&state={}", query.get("state"));

    for (target, cookie, status, text) in [
        (&*callback, "", 400, "Missing CSRF Cookie"),
        (&*callback, "_vmauth_sso_csrf=abc.def", 400, "Invalid CSRF Cookie"),
        ("/_vmauth/sso/callback?code=abc&state=x", &*csrf, 400, "Invalid state parameter"),
        (&format!("{}&error=<x>", callback), &*csrf, 401, "&lt;x&gt;"),
        (&callback.replace("code", "c"), &*csrf, 400, "Missing code parameter"),
    ] {
        let w = get(target, cookie);
        let page = String::from_utf8_lossy(w.body()).into_owned();
        assert_eq!(w.status(), status, "{page}");
        assert!(page.contains(text), "{page}");
    }

    let w = get(&callback, &csrf);
    assert_eq!(w.status(), 302, "{}", String::from_utf8_lossy(w.body()));
    assert_eq!(w.headers().value("Location"), "/graph?a=b");
    let session = set_cookie(&w, SSO_COOKIE_NAME);

    let w = get("/graph", &session);
    assert_eq!(w.status(), 200);
    let token_len = "Bearer ".len() + session.len() - SSO_COOKIE_NAME.len() - 1;
    assert_eq!(String::from_utf8_lossy(w.body()), format!("token: {token_len}"));
}

#[test]
fn rejects_malformed_discovery_documents() {
    for body in [json!({}), json!([]), json!({"issuer": 5}), Value::Null] {
        let idp = Backend::start(move |_| BackendResponse::text(body.to_string()));
        // The config is accepted; the users of the provider can't log in.
        gateway(&format!("users: [{{jwt: {{oidc: {{issuer: '{}'}}}}, url_prefix: 'http://a'}}]", idp.url()));
    }
}
