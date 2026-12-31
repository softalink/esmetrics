//! Ports of `sso_test.go`.
use anyhow::Result;
use esm_runtime::clock;

use super::super::config::{AuthConfig, parse_auth_config};
use super::super::sso::{
    RESERVED_AUTH_PARAMS, SsoOidcConfig, normalize_sso_configs, sign_csrf_cookie, sso_config_for_host,
    verify_csrf_cookie,
};

fn parse(s: &str) -> Result<AuthConfig> {
    let mut ac = parse_auth_config(s.as_bytes())?;
    normalize_sso_configs(&mut ac.sso)?;
    Ok(ac)
}

/// Calls `f` with the config made of the common settings and `extra`.
fn with_oidc<T>(extra: &str, f: impl FnOnce(&SsoOidcConfig) -> T) -> T {
    let s = format!(
        r#"
sso:
- src_host: ".*"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    {extra}
"#
    );
    let ac = parse(&s).unwrap();
    f(sso_config_for_host(&ac, "example.com").unwrap())
}

#[test]
fn sso_config_get_session_duration() {
    let now = i64::try_from(clock::now_secs()).unwrap();
    let f = |session_duration: &str, token_expires_at: i64, expected_secs: u64| {
        let got = with_oidc(&format!("session_duration: {session_duration}"), |c| c.session_duration(token_expires_at));
        // Truncated, since the time goes on.
        assert_eq!(got.as_secs() / 10 * 10, expected_secs, "{session_duration} {token_expires_at}");
    };

    // session duration not set (default 10m), token expiry is longer — use default
    f("", now + 3600, 600);
    // session duration not set (default 10m), token expiry is shorter — use token expiry
    f("", now + 121, 120);
    // session duration is less than token expiry — use session duration
    f("10m", now + 3600, 600);
    // token expiry is less than session duration — use token expiry
    f("1h", now + 121, 120);
    // token already expired — returns 0
    f("10m", now - 60, 0);
    // token already expired, no session duration set — returns 0
    f("", now - 60, 0);
    // session_duration explicitly null (default 10m), token expiry is longer — use default
    f("null", now + 3600, 600);
}

#[test]
fn sso_config_get_callback_url() {
    let f = |host: &str, insecure: bool, expected: &str| {
        assert_eq!(with_oidc(&format!("insecure: {insecure}"), |c| c.callback_url(host)), expected);
    };

    // secure (default)
    f("example.com", false, "https://example.com/_vmauth/sso/callback");
    // insecure
    f("example.com", true, "http://example.com/_vmauth/sso/callback");
    // host with port, secure
    f("example.com:8427", false, "https://example.com:8427/_vmauth/sso/callback");
    // host with port, insecure
    f("localhost:8427", true, "http://localhost:8427/_vmauth/sso/callback");
}

#[test]
fn sso_config_get_authentication_url() {
    let f = |endpoint: &str, auth_params: &str, expected: &str| {
        let extra = format!("scopes: [\"openid\", \"email\"]\n    auth_params: {auth_params}");
        let callback = "https://example.com/_vmauth/sso/callback";
        let got = with_oidc(&extra, |c| c.authentication_url(endpoint, callback, "theNonce", "theState"));
        assert_eq!(got.unwrap(), expected);
    };

    // no auth params
    f(
        "https://idp.example.com/auth",
        "null",
        "https://idp.example.com/auth?client_id=my-client&nonce=theNonce&redirect_uri=https%3A%2F%2Fexample.com%2F_vmauth%2Fsso%2Fcallback&response_type=code&scope=openid+email&state=theState",
    );
    // custom auth params
    f(
        "https://idp.example.com/auth",
        r#"{hd: "example.com", prompt: "select account"}"#,
        "https://idp.example.com/auth?client_id=my-client&hd=example.com&nonce=theNonce&prompt=select+account&redirect_uri=https%3A%2F%2Fexample.com%2F_vmauth%2Fsso%2Fcallback&response_type=code&scope=openid+email&state=theState",
    );
    // query params of the authorization endpoint are retained
    f(
        "https://idp.example.com/auth?tenant=foo",
        r#"{hd: "example.com"}"#,
        "https://idp.example.com/auth?client_id=my-client&hd=example.com&nonce=theNonce&redirect_uri=https%3A%2F%2Fexample.com%2F_vmauth%2Fsso%2Fcallback&response_type=code&scope=openid+email&state=theState&tenant=foo",
    );
    // builtin params in the authorization endpoint are overridden
    f(
        "https://idp.example.com/auth?state=evil&client_id=evil",
        "null",
        "https://idp.example.com/auth?client_id=my-client&nonce=theNonce&redirect_uri=https%3A%2F%2Fexample.com%2F_vmauth%2Fsso%2Fcallback&response_type=code&scope=openid+email&state=theState",
    );
}

#[test]
fn sso_config_get_authentication_url_builtin_params_override() {
    // normalize rejects builtin params in auth_params; make sure they cannot override builtin values even if it is bypassed
    let mut c = SsoOidcConfig {
        client_id: "my-client".to_owned(),
        scopes: vec!["openid".to_owned()],
        ..SsoOidcConfig::default()
    };
    c.auth_params.insert("hd".to_owned(), "example.com".to_owned());
    for name in RESERVED_AUTH_PARAMS {
        c.auth_params.insert(name.to_owned(), "evil".to_owned());
    }
    let callback = "https://example.com/_vmauth/sso/callback";
    let got = c.authentication_url("https://idp.example.com/auth", callback, "theNonce", "theState").unwrap();
    assert_eq!(
        got,
        "https://idp.example.com/auth?client_id=my-client&hd=example.com&nonce=theNonce&redirect_uri=https%3A%2F%2Fexample.com%2F_vmauth%2Fsso%2Fcallback&response_type=code&scope=openid&state=theState"
    );
}

#[test]
fn sso_config_get_authentication_url_failure() {
    let f = |endpoint: &str| {
        let c = SsoOidcConfig { client_id: "my-client".to_owned(), ..SsoOidcConfig::default() };
        let callback = "https://example.com/_vmauth/sso/callback";
        let result = c.authentication_url(endpoint, callback, "theNonce", "theState");
        assert!(result.is_err(), "expecting an error for authorization endpoint {endpoint:?}");
    };

    // invalid URL
    f("https://idp.example.com/auth\x7f");
    // query cannot be parsed without dropping parameters
    f("https://idp.example.com/auth?tenant=foo;bar");
}

#[test]
fn sso_config_get_redirect_url() {
    let f = |default_redirect_url: &str, redirect: &str, expected: &str| {
        let extra = format!("default_redirect_url: {default_redirect_url}");
        assert_eq!(with_oidc(&extra, |c| c.redirect_url(redirect).to_owned()), expected);
    };

    // valid relative path
    f("", "/dashboard", "/dashboard");
    // valid relative path with query
    f("", "/dashboard?tab=1", "/dashboard?tab=1");
    // absolute URL — falls back to "/"
    f("", "https://evil.com", "/");
    // protocol-relative URL — falls back to "/"
    f("", "//evil.com", "/");
    // open redirect with backslash — falls back to "/"
    f("", r"/\evil.com", "/");
    // open redirect with dot segments — falls back to "/"
    f("", "/../evil.com", "/");
    // empty redirect — falls back to "/"
    f("", "", "/");
    // absolute URL with default_redirect_url set — uses default
    f("/home", "https://evil.com", "/home");
    // protocol-relative URL with default_redirect_url set — uses default
    f("/home", "//evil.com", "/home");
    // valid relative path with default_redirect_url set — uses the path
    f("/home", "/dashboard", "/dashboard");
}

#[test]
fn sso_config_get_sso_config_for_host() {
    let f = |s: &str, host: &str, expected_found: bool| {
        let ac = parse(s).unwrap();
        assert_eq!(sso_config_for_host(&ac, host).is_some(), expected_found, "host {host:?} in {s}");
    };

    // matching host
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        "example.com",
        true,
    );
    // non-matching host
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        "other.com",
        false,
    );
    // regex pattern matching
    f(
        r#"
sso:
- src_host: ".*\\.example\\.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        "app.example.com",
        true,
    );
    // regex pattern not matching
    f(
        r#"
sso:
- src_host: ".*\\.example\\.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        "example.com",
        false,
    );
    // multiple sso configs, second matches
    f(
        r#"
sso:
- src_host: "first.com"
  oidc:
    issuer: https://idp.first.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
- src_host: "second.com"
  oidc:
    issuer: https://idp.second.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        "second.com",
        true,
    );
    // partial match rejected due to anchoring
    f(
        r#"
sso:
- src_host: "example"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#,
        "example.com",
        false,
    );
    // no sso configs
    f(
        r"
users:
- username: foo
  password: bar
  url_prefix: http://foo.bar
",
        "example.com",
        false,
    );
}

#[test]
fn sso_config_normalize_success() {
    let f = |s: &str| {
        let ac = parse(s).unwrap();
        for sso in ac.sso.iter().flatten() {
            let scopes = &sso.oidc.as_ref().unwrap().scopes;
            assert!(scopes.iter().any(|s| s == "openid"), "expected openid scope to be present; got {scopes:?}");
        }
    };

    // minimal valid config
    f(r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#);
    // http issuer scheme
    f(r#"
sso:
- src_host: "localhost"
  oidc:
    issuer: http://localhost:8080
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
"#);
    // custom scopes with openid already present
    f(r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    scopes: ["openid", "profile"]
"#);
    // custom scopes without openid - should be added automatically
    f(r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    scopes: ["profile"]
"#);
    // custom session duration
    f(r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    session_duration: "1h"
"#);
    // multiple sso configs
    f(r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
- src_host: "other.com"
  oidc:
    issuer: https://idp.other.com
    client_id: other-client
    client_secret: other-secret
    cookie_secret: "abcdef0123456789"
"#);
}

#[test]
fn sso_config_normalize_failure() {
    let f = |s: &str, expected: &str| {
        let err = parse(s).err().unwrap_or_else(|| panic!("expecting an error for {s}"));
        assert_eq!(format!("{err:#}"), expected);
    };

    // missing src_host
    f(
        r"
sso:
- oidc:
    issuer: https://idp.example.com
",
        "sso.0: src_host is required",
    );
    // missing oidc
    f(
        r#"
sso:
- src_host: "example.com"
"#,
        "sso.0: oidc is required",
    );
    // missing issuer
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    client_id: my-client
"#,
        "sso.0: oidc.issuer is required",
    );
    // invalid issuer URL
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: "://bad"
"#,
        "sso.0: oidc.issuer must be a valid URL",
    );
    // issuer with unsupported scheme
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: ftp://idp.example.com
"#,
        "sso.0: oidc.issuer must have http or https scheme",
    );
    // missing client_id
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
"#,
        "sso.0: oidc.client_id is required",
    );
    // missing client_secret
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
"#,
        "sso.0: oidc.client_secret is required",
    );
    // cookie_secret too short
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "short"
"#,
        "sso.0: oidc.cookie_secret must be at least 16 characters long",
    );
    // invalid session_duration
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    session_duration: "invalid"
"#,
        r#"sso.0: oidc.session_duration: time: invalid duration "invalid""#,
    );
    // negative session_duration
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    session_duration: "-5m"
"#,
        "sso.0: oidc.session_duration must not be negative",
    );
    // second sso config fails
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
- src_host: "other.com"
  oidc:
    issuer: ftp://bad
"#,
        "sso.1: oidc.issuer must have http or https scheme",
    );
    // auth_params with empty key
    f(
        r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    auth_params:
      "": foo
"#,
        "sso.0: oidc.auth_params must not contain empty keys",
    );
    // auth_params overriding builtin parameters
    for name in RESERVED_AUTH_PARAMS {
        f(
            &r#"
sso:
- src_host: "example.com"
  oidc:
    issuer: https://idp.example.com
    client_id: my-client
    client_secret: my-secret
    cookie_secret: "0123456789abcdef"
    auth_params:
      {NAME}: foo
"#
            .replace("{NAME}", name),
            &format!("sso.0: oidc.auth_params must not override {name:?}; it is set by esmauth"),
        );
    }
}

#[test]
fn sign_verify_csrf_cookie() {
    // round-trip sign and verify
    let signed = sign_csrf_cookie("nonce123", "state456", "/dashboard", "secret0123456789");
    let got = verify_csrf_cookie(&signed, "secret0123456789").unwrap();
    assert_eq!(got.nonce, "nonce123");
    assert_eq!(got.state, "state456");
    assert_eq!(got.redirect_url, "/dashboard");

    // redirectURL with colons
    let signed = sign_csrf_cookie("n", "s", "/path:with:colons", "secret0123456789");
    let got = verify_csrf_cookie(&signed, "secret0123456789").unwrap();
    assert_eq!(got.redirect_url, "/path:with:colons");

    let error = |value: &str, secret: &str| verify_csrf_cookie(value, secret).unwrap_err().to_string();
    // missing separator
    assert!(error("noseparator", "secret").contains("missing separator"));

    // wrong secret
    let signed = sign_csrf_cookie("nonce", "state", "/path", "secret0123456789");
    assert!(error(&signed, "wrongsecret12345").contains("signature mismatch"));

    // tampered payload — inject a symbol into valid signed cookie
    let tampered = format!("{}X{}", &signed[..10], &signed[11..]);
    assert!(error(&tampered, "secret0123456789").contains("signature mismatch"));

    let assert_panic = |name: &str, f: &dyn Fn()| {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        assert!(result.is_err(), "{name}: expected panic, got none");
    };
    // empty nonce panics
    assert_panic("empty nonce", &|| drop(sign_csrf_cookie("", "state", "/", "secret0123456789")));

    // empty state panics
    assert_panic("empty state", &|| drop(sign_csrf_cookie("nonce", "", "/", "secret0123456789")));

    // empty cookieSecret panics
    assert_panic("empty cookie_secret in sign", &|| drop(sign_csrf_cookie("nonce", "state", "/", "")));
    assert_panic("empty cookie_secret in verify", &|| drop(verify_csrf_cookie(&signed, "")));
}
