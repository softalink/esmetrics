//! `TestRequestHandler` of `main_test.go`.
use std::sync::atomic::{AtomicUsize, Ordering};

use esm_http::netutil::dns::set_resolver;
use esm_runtime::flagutil::FlagValue;

use super::*;

fn password(name: &'static str, value: &str) -> Password {
    let mut password = Password::new(name);
    password.set(value).unwrap();
    password
}

fn unexpected(_: &BackendRequest) -> BackendResponse {
    panic!("backend handler shouldn't be called");
}

fn echo_url(r: &BackendRequest) -> BackendResponse {
    BackendResponse::text(r.requested_url())
}

fn echo_user_agent(r: &BackendRequest) -> BackendResponse {
    BackendResponse::text(format!("{}\nUser-Agent={}", r.requested_url(), r.header("User-Agent")))
}

fn echo_headers(r: &BackendRequest) -> BackendResponse {
    let headers: String = r.headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
    BackendResponse {
        headers: vec![("Foo", "bar".to_owned())],
        ..BackendResponse::text(format!("{}\n{headers}", r.requested_url()))
    }
}

/// Go shows credentials in three of the responses, which are masked here: the password in the URL of a missing route and
/// of a denied path, and the invalid auth token.
#[test]
fn request_handler() {
    fn f(
        options: Options,
        config: &str,
        request_url: &str,
        handler: impl Fn(&BackendRequest) -> BackendResponse + Send + Sync + 'static,
        expected: &str,
    ) {
        let backend = Backend::start(handler);
        let gateway = gateway_with(options, &config.replace("{BACKEND}", &backend.url()));
        let mut r = Request::new("GET", request_url).unwrap();
        r.request_uri = r.url.request_uri();
        r.remote_addr = "42.2.3.84:6789".to_owned();
        r.headers.set("X-Forwarded-For", "12.34.56.78");
        r.headers.set("Connection", "Some-Header,Other-Header");
        r.headers.set("Some-Header", "foobar");
        r.headers.set("Pass-Header", "abc");
        let response = serve(&gateway, &mut r);
        assert_eq!(response.trim(), expected.replace("{BACKEND}", &backend.url()).trim(), "{config}");
    }

    f(
        options(),
        r"
unauthorized_user:
  url_prefix: {BACKEND}/foo?bar=baz",
        "http://some-host.com/abc/def?some_arg=some_value",
        echo_headers,
        r"
statusCode=200
Foo: bar
requested_url={BACKEND}/foo/abc/def?bar=baz&some_arg=some_value
Pass-Header: abc
User-Agent: vmauth
X-Forwarded-For: 12.34.56.78, 42.2.3.84",
    );
    // with default_url
    f(
        options(),
        r"
unauthorized_user:
  default_url: {BACKEND}/default
  url_map:
  - src_paths:
    - /empty
    url_prefix: {BACKEND}/empty",
        "http://some-host.com/abc/def?some_arg=some_value",
        echo_headers,
        r"
statusCode=200
Foo: bar
requested_url={BACKEND}/default?request_path=http%3A%2F%2Fsome-host.com%2Fabc%2Fdef%3Fsome_arg%3Dsome_value
Pass-Header: abc
User-Agent: vmauth
X-Forwarded-For: 12.34.56.78, 42.2.3.84",
    );
    // routing of all failed to authorize requests to unauthorized_user (issue #7543)
    f(
        options(),
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo"
  keep_original_host: true"#,
        "http://foo:invalid-secret@some-host.com/abc/def",
        echo_url,
        r"
statusCode=200
requested_url=http://some-host.com/foo/abc/def",
    );
    // keep_original_host
    f(
        options(),
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo?bar=baz"
  keep_original_host: true"#,
        "http://some-host.com/abc/def",
        echo_url,
        r"
statusCode=200
requested_url=http://some-host.com/foo/abc/def?bar=baz",
    );
    // override user-agent header
    f(
        options(),
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo?bar=baz"
  headers:
  - "User-Agent: foobar""#,
        "http://some-host.com/abc/def",
        echo_user_agent,
        r"
statusCode=200
requested_url={BACKEND}/foo/abc/def?bar=baz
User-Agent=foobar",
    );
    // delete user-agent header
    f(
        options(),
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo?bar=baz"
  headers:
  - "User-Agent:""#,
        "http://some-host.com/abc/def",
        echo_user_agent,
        r"
statusCode=200
requested_url={BACKEND}/foo/abc/def?bar=baz
User-Agent=Go-http-client/1.1",
    );
    // override request host with non-empty host
    f(
        options(),
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo?bar=baz"
  headers:
  - "Host: other-host:12345"
  - "abc:""#,
        "http://some-host.com/abc/def",
        echo_url,
        r"
statusCode=200
requested_url=http://other-host:12345/foo/abc/def?bar=baz",
    );
    // override request host with empty host
    f(
        options(),
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo?bar=baz"
  headers:
  - "Host:""#,
        "http://some-host.com/abc/def",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/foo/abc/def?bar=baz",
    );
    // /-/reload handler failure
    f(
        Options { reload_auth_key: password("reloadAuthKey", "secret"), ..options() },
        r#"
unauthorized_user:
  url_prefix: "{BACKEND}/foo""#,
        "http://some-host.com/-/reload",
        unexpected,
        r"
statusCode=401
Expected to receive non-empty authKey when -reloadAuthKey is set",
    );
    // missing authorization
    f(
        options(),
        r#"
users:
- username: foo
  url_prefix: "{BACKEND}/bar""#,
        "http://some-host.com/a/b",
        unexpected,
        r#"
statusCode=401
Www-Authenticate: Basic realm="Restricted"
missing 'Authorization' request header"#,
    );
    // incorrect authorization
    f(
        options(),
        r#"
users:
- username: foo
  password: secret
  url_prefix: "{BACKEND}/bar""#,
        "http://foo:invalid-secret@some-host.com/a/b",
        unexpected,
        r"
statusCode=401
Unauthorized",
    );
    // incorrect authorization with logging invalid auth tokens
    f(
        Options { log_invalid_auth_tokens: true, ..options() },
        r#"
users:
- username: foo
  password: secret
  url_prefix: "{BACKEND}/bar""#,
        "http://foo:invalid-secret@some-host.com/a/b?c=d",
        unexpected,
        r#"
statusCode=401
cannot authorize request with auth tokens ["http_auth:Basic xxxxx"]"#,
    );
    // correct authorization
    f(
        options(),
        r#"
users:
- username: foo
  password: secret
  url_prefix: "{BACKEND}/bar""#,
        "http://foo:secret@some-host.com/a/b",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/bar/a/b",
    );
    // correct authorization but unexisted path, hence missing route error.
    f(
        options(),
        r#"
users:
- username: foo
  password: secret
  url_map:
  - src_paths:
    - "/api/v1/write"
    url_prefix: "{BACKEND}/bar""#,
        "http://foo:secret@some-host.com/a/b",
        echo_url,
        r#"
statusCode=400
user foo missing route for "http://foo:xxxxx@some-host.com/a/b""#,
    );
    // correct authorization but path denied via deny_paths
    f(
        options(),
        r#"
users:
- username: foo
  password: secret
  url_map:
  - src_paths:
    - "/select/.*"
    deny_paths:
    - "/select/[^/]+/prometheus/api/v1/status/active_queries"
    url_prefix: "{BACKEND}/bar""#,
        "http://foo:secret@some-host.com/select/0/prometheus/api/v1/status/active_queries",
        unexpected,
        r#"statusCode=403
user foo is denied access to "http://foo:xxxxx@some-host.com/select/0/prometheus/api/v1/status/active_queries" via `deny_paths`"#,
    );
    // unauthorized request to a path denied via deny_paths for unauthorized_user, while other users are configured:
    // authorization must be requested instead of confirming that the path is denied (issue #5236).
    f(
        options(),
        r#"
users:
- username: someone
  password: secret
  url_prefix: "{BACKEND}/other"
unauthorized_user:
  url_map:
  - src_paths:
    - "/select/.*"
    deny_paths:
    - "/select/[^/]+/prometheus/api/v1/status/active_queries"
    url_prefix: "{BACKEND}/bar""#,
        "http://some-host.com/select/0/prometheus/api/v1/status/active_queries",
        unexpected,
        r#"
statusCode=401
Www-Authenticate: Basic realm="Restricted"
missing 'Authorization' request header"#,
    );
    // verify how path cleanup works
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: {BACKEND}/foo?bar=baz",
        "http://some-host.com/../../a//.///bar/",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/foo/a/bar/?bar=baz",
    );
    // verify how path cleanup works for url without path
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: {BACKEND}/foo?bar=baz",
        "http://some-host.com/",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/foo?bar=baz",
    );
    // verify how path cleanup works for url without path if url_prefix path ends with /
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: {BACKEND}/foo/?bar=baz",
        "http://some-host.com/",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/foo/?bar=baz",
    );
    // verify how path cleanup works for url without path and the url_prefix without path prefix
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: {BACKEND}/?bar=baz",
        "http://some-host.com/",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/?bar=baz",
    );
    // verify routing to default_url
    f(
        options(),
        r#"
unauthorized_user:
  url_map:
  - src_paths: ["/foo/.+"]
    url_prefix: {BACKEND}/x-foo/
  default_url: {BACKEND}/404.html"#,
        "http://some-host.com/abc?de=fg",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/404.html?request_path=http%3A%2F%2Fsome-host.com%2Fabc%3Fde%3Dfg",
    );
    // verify routing to default url_prefix
    f(
        options(),
        r#"
unauthorized_user:
  url_map:
  - src_paths: ["/foo/.+"]
    url_prefix: {BACKEND}/x-foo/
  url_prefix: {BACKEND}/default"#,
        "http://some-host.com/abc?de=fg",
        echo_url,
        r"
statusCode=200
requested_url={BACKEND}/default/abc?de=fg",
    );
    // missing default_url and default url_prefix for unauthorized user
    f(
        options(),
        r#"
unauthorized_user:
  url_map:
  - src_paths: ["/foo/.+"]
    url_prefix: {BACKEND}/x-foo/"#,
        "http://some-host.com/abc?de=fg",
        unexpected,
        r#"
statusCode=400
user unauthorized missing route for "http://some-host.com/abc?de=fg""#,
    );
    // missing default_url and default url_prefix for unauthorized user with dump_request_on_errors enabled
    f(
        options(),
        r#"
unauthorized_user:
  dump_request_on_errors: true
  url_map:
  - src_paths: ["/foo/.+"]
    url_prefix: {BACKEND}/x-foo/"#,
        "http://some-host.com/abc?de=fg",
        unexpected,
        r#"
statusCode=400
user unauthorized missing route for "http://some-host.com/abc?de=fg" (host: "some-host.com"; path: "/abc"; args: "de=fg"; headers:Connection: Some-Header,Other-Header
Pass-Header: abc
Some-Header: foobar
X-Forwarded-For: 12.34.56.78
)"#,
    );
    // missing default_url and default url_prefix for unauthorized user when there are configs for authorized users
    f(
        options(),
        r#"
users:
- username: some-user
  url_map:
  - src_paths: ["/foo/.+"]
    url_prefix: {BACKEND}/x-foo/
unauthorized_user:
  url_map:
  - src_paths: ["/abc/.*"]
    url_prefix: {BACKEND}/x-bar"#,
        "http://some-host.com/abc?de=fg",
        unexpected,
        r#"
statusCode=401
Www-Authenticate: Basic realm="Restricted"
missing 'Authorization' request header"#,
    );
    // all the backend_urls are unavailable for unauthorized user
    f(
        options(),
        r#"
unauthorized_user:
  url_map:
  - src_paths: ["/foo/.*"]
    url_prefix:
    - http://127.0.0.1:1/
    - http://127.0.0.1:2/"#,
        "http://some-host.com/foo/?de=fg",
        unexpected,
        r#"
statusCode=502
all the 2 backends for the user "unauthorized" are unavailable for proxying the request - check previous WARN logs to see the exact error for each failed backend"#,
    );
    // all the backend_urls are unavailable for authorized user
    f(
        options(),
        r#"
users:
- username: some-user
  url_map:
  - src_paths: ["/foo/.*"]
    url_prefix:
    - http://127.0.0.1:1/
    - http://127.0.0.1:2/"#,
        "http://some-user@some-host.com/foo/?de=fg",
        unexpected,
        r#"
statusCode=502
all the 2 backends for the user "some-user" are unavailable for proxying the request - check previous WARN logs to see the exact error for each failed backend"#,
    );
    // zero discovered backend IPs
    let original_resolver = set_resolver(Arc::new(FakeResolver {
        ips: BTreeMap::from([("some-addr", vec![])]),
        ..FakeResolver::default()
    }));
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: ['http://some-addr:1234/foo/bar']
  discover_backend_ips: true",
        "http://abc.com/def/?de=fg",
        unexpected,
        r#"
statusCode=502
all the 0 backends for the user "unauthorized" are unavailable for proxying the request - check previous WARN logs to see the exact error for each failed backend"#,
    );
    set_resolver(original_resolver);

    // retry_status_codes failure
    let retries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&retries);
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: ['{BACKEND}/path1', '{BACKEND}/path2']
  retry_status_codes: [500, 502]",
        "http://some-host.com/foo/?de=fg",
        move |_: &BackendRequest| {
            counter.fetch_add(1, Ordering::SeqCst);
            BackendResponse::status(500)
        },
        r#"
statusCode=502
all the 2 backends for the user "unauthorized" are unavailable for proxying the request - check previous WARN logs to see the exact error for each failed backend"#,
    );
    assert_eq!(retries.load(Ordering::SeqCst), 2, "unexpected number of retries");
    // retry_status_codes success
    let retries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&retries);
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: ['{BACKEND}/path1', '{BACKEND}/path2']
  retry_status_codes: [500, 502]",
        "http://some-host.com/foo/?de=fg",
        move |r: &BackendRequest| {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 { BackendResponse::status(500) } else { echo_url(r) }
        },
        r"
statusCode=200
requested_url={BACKEND}/path2/foo/?de=fg",
    );
    assert_eq!(retries.load(Ordering::SeqCst), 2, "unexpected number of retries");
    // make sure that empty config value erases client extra filters and extra labels
    f(
        options(),
        r"
unauthorized_user:
  url_prefix: {BACKEND}/foo?bar=baz&extra_filters[]=&extra_label=&extra_filters=",
        "http://some-host.com/abc/def?some_arg=some_value&extra_filters[]=baz&extra_label=tenant=admin&extra_filters=bar",
        echo_headers,
        r"
statusCode=200
Foo: bar
requested_url={BACKEND}/foo/abc/def?bar=baz&extra_filters=&extra_filters%5B%5D=&extra_label=&some_arg=some_value
Pass-Header: abc
User-Agent: vmauth
X-Forwarded-For: 12.34.56.78, 42.2.3.84",
    );
}
