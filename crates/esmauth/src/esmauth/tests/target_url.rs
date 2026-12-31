//! Ports of `target_url_test.go`.
use esm_http::headers::Headers;
use esm_http::url::Url;

use super::super::config::tests::{regexs, url_prefix};
use super::super::config::{UrlMap, UserInfo, parse_auth_config};
use super::super::target_url::{self, Route, normalize_url};
use super::*;

#[test]
fn drop_prefix_parts() {
    let f = |path: &str, parts: i64, expected: &str| {
        assert_eq!(target_url::drop_prefix_parts(path, parts), expected, "{path:?} {parts}");
    };

    f("", 0, "");
    f("", 1, "");
    f("", 10, "");
    f("foo", 0, "foo");
    f("foo", -1, "foo");
    f("foo", 1, "");

    f("/foo", 0, "/foo");
    f("/foo/bar", 0, "/foo/bar");
    f("/foo/bar/baz", 0, "/foo/bar/baz");

    f("foo", 0, "foo");
    f("foo/bar", 0, "foo/bar");
    f("foo/bar/baz", 0, "foo/bar/baz");

    f("/foo/", 0, "/foo/");
    f("/foo/bar/", 0, "/foo/bar/");
    f("/foo/bar/baz/", 0, "/foo/bar/baz/");

    f("/foo", 1, "");
    f("/foo/bar", 1, "/bar");
    f("/foo/bar/baz", 1, "/bar/baz");

    f("foo", 1, "");
    f("foo/bar", 1, "/bar");
    f("foo/bar/baz", 1, "/bar/baz");

    f("/foo/", 1, "/");
    f("/foo/bar/", 1, "/bar/");
    f("/foo/bar/baz/", 1, "/bar/baz/");

    f("/foo", 2, "");
    f("/foo/bar", 2, "");
    f("/foo/bar/baz", 2, "/baz");

    f("foo", 2, "");
    f("foo/bar", 2, "");
    f("foo/bar/baz", 2, "/baz");

    f("/foo/", 2, "");
    f("/foo/bar/", 2, "/");
    f("/foo/bar/baz/", 2, "/baz/");

    f("/foo", 3, "");
    f("/foo/bar", 3, "");
    f("/foo/bar/baz", 3, "");

    f("foo", 3, "");
    f("foo/bar", 3, "");
    f("foo/bar/baz", 3, "");

    f("/foo/", 3, "");
    f("/foo/bar/", 3, "");
    f("/foo/bar/baz/", 3, "/");

    f("/foo/", 4, "");
    f("/foo/bar/", 4, "");
    f("/foo/bar/baz/", 4, "");
}

#[test]
fn user_info_get_url_prefix_by_src_headers_and_query_args() {
    let f = |config: &str, request_uri: &str, request_headers: &[&str], expected: &str| {
        let ac = parse_auth_config(config.as_bytes()).unwrap();
        let user = ac.unauthorized_user.unwrap();
        let u = Url::parse(request_uri).unwrap();
        let mut h = Headers::new();
        for rh in request_headers {
            let (name, value) = rh.split_once(':').unwrap();
            h.add(name, value.trim());
        }
        let got = match user.info.route(&u, &u.host, &h) {
            Route::Found(up, _) => up.backend_url().unwrap().url.to_string(),
            Route::Missing => String::new(),
            Route::Denied => panic!("unexpected denied request for {request_uri:?}"),
        };
        assert_eq!(got, expected, "{request_uri} {request_headers:?} {config}");
    };

    let headers_any = r#"
unauthorized_user:
  url_map:
  - src_headers: ["AccountID: 1", "ProjectID: 0"]
    url_prefix: http://backend
"#;
    f(headers_any, "/select", &["AccountID: 1", "ProjectID: 0"], "http://backend");
    f(headers_any, "/select", &["AccountID: 1", "ProjectID: 2"], "http://backend");
    f(headers_any, "/select", &["AccountID: 2", "ProjectID: 0"], "http://backend");
    f(headers_any, "/select", &["AccountID: 1"], "http://backend");
    f(headers_any, "/select", &["AccountID: 2", "ProjectID: 2"], "");
    f(headers_any, "/select", &[], "");

    let headers_all = r#"
unauthorized_user:
  url_map:
  - src_headers: ["AccountID: 1", "ProjectID: 0"]
    src_headers_match_all: true
    url_prefix: http://backend
"#;
    f(headers_all, "/select", &["AccountID: 1", "ProjectID: 0"], "http://backend");
    f(headers_all, "/select", &["AccountID: 1", "ProjectID: 2"], "");
    f(headers_all, "/select", &["AccountID: 2", "ProjectID: 0"], "");
    f(headers_all, "/select", &["AccountID: 1"], "");
    f(headers_all, "/select", &["ProjectID: 0"], "");
    f(headers_all, "/select", &[], "");

    let query_args_any = r#"
unauthorized_user:
  url_map:
  - src_query_args: ["foo=1", "bar=~b.+"]
    url_prefix: http://backend
"#;
    f(query_args_any, "/select?foo=1&bar=baz", &[], "http://backend");
    f(query_args_any, "/select?foo=1", &[], "http://backend");
    f(query_args_any, "/select?bar=baz", &[], "http://backend");
    f(query_args_any, "/select?foo=2&bar=x", &[], "");
    f(query_args_any, "/select", &[], "");

    let query_args_all = r#"
unauthorized_user:
  url_map:
  - src_query_args: ["foo=1", "bar=~b.+"]
    src_query_args_match_all: true
    url_prefix: http://backend
"#;
    f(query_args_all, "/select?foo=1&bar=baz", &[], "http://backend");
    f(query_args_all, "/select?foo=2&foo=1&bar=baz", &[], "http://backend");
    f(query_args_all, "/select?foo=1", &[], "");
    f(query_args_all, "/select?bar=baz", &[], "");
    f(query_args_all, "/select?foo=1&bar=x", &[], "");
    f(query_args_all, "/select", &[], "");
}

/// A user with the backends which `resolver` knows.
fn user_with_discovery(resolver: FakeResolver, url_maps: Vec<UrlMap>) -> UserInfo {
    let mut ui = UserInfo {
        url_maps,
        discover_backend_ips: Some(true),
        url_prefix: Some(url_prefix(&["http://non-exist-dns-addr"])),
        ..Default::default()
    };
    ui.init_urls().unwrap();
    let prefixes = ui.url_maps.iter().map(|m| &m.url_prefix).chain([&ui.url_prefix]);
    for up in prefixes.flatten() {
        up.discover_backend_addrs(&resolver, false);
    }
    ui
}

#[test]
fn user_info_get_backend_url_srv() {
    let f = |ui: &UserInfo, request_uri: &str, expected: &str| {
        let u = normalize_url(&Url::parse(request_uri).unwrap());
        let Route::Found(up, _) = ui.route(&u, &u.host, &Headers::new()) else {
            panic!("cannot match available backend for {request_uri:?}");
        };
        let bu = up.backend_url().unwrap();
        let target = target_url::merge_urls(&bu.url, &u, up.drop_src_path_prefix_parts, &up.merge_query_args);
        assert_eq!(target.to_string(), expected);
    };

    // Discover backendURL with SRV hostnames
    let resolver = FakeResolver {
        srv: BTreeMap::from([("vmselect", vec![("10.6.142.50", 8481), ("10.6.142.51", 8481)])]),
        ips: BTreeMap::from([("vminsert", vec!["10.6.142.52"])]),
    };
    let url_maps = vec![
        UrlMap {
            src_paths: regexs(&["/select/.+"]),
            url_prefix: Some(url_prefix(&["http://srv+vmselect"])),
            ..Default::default()
        },
        UrlMap {
            src_paths: regexs(&["/insert/.+"]),
            url_prefix: Some(url_prefix(&["http://vminsert:8480"])),
            ..Default::default()
        },
    ];
    let ui = user_with_discovery(resolver, url_maps);

    let query = "/select/0/prometheus/api/v1/query?query=up";
    f(&ui, query, "http://10.6.142.50:8481/select/0/prometheus/api/v1/query?query=up");
    f(&ui, query, "http://10.6.142.51:8481/select/0/prometheus/api/v1/query?query=up");
    f(&ui, "/insert/0/prometheus/api/v1/write", "http://10.6.142.52:8480/insert/0/prometheus/api/v1/write");
    // unsuccessful dns resolve
    f(&ui, "/test", "http://non-exist-dns-addr/test");
}

#[test]
fn user_info_get_backend_url_srv_zero_backends() {
    let resolver = FakeResolver { srv: BTreeMap::from([("vmselect", vec![])]), ..FakeResolver::default() };
    let url_maps = vec![UrlMap {
        src_paths: regexs(&["/select/.+"]),
        url_prefix: Some(url_prefix(&["http://srv+vmselect"])),
        ..Default::default()
    }];
    let ui = user_with_discovery(resolver, url_maps);
    let u = normalize_url(&Url::parse("/select/0/prometheus/api/v1/query?query=up").unwrap());
    let Route::Found(up, _) = ui.route(&u, &u.host, &Headers::new()) else { panic!("cannot match available backend") };
    assert!(up.backend_url().is_none(), "expecting no backend");
}

#[test]
fn create_target_url_failure() {
    let f = |ui: &UserInfo, request_uri: &str, expected_denied: bool| {
        let u = normalize_url(&Url::parse(request_uri).unwrap());
        match ui.route(&u, &u.host, &Headers::new()) {
            Route::Found(..) => panic!("unexpected backend for {request_uri:?}"),
            Route::Denied => assert!(expected_denied),
            Route::Missing => assert!(!expected_denied),
        }
    };
    f(&UserInfo::default(), "/foo/bar", false);
    f(
        &UserInfo {
            url_maps: vec![UrlMap {
                src_paths: regexs(&["/api/v1/query"]),
                url_prefix: Some(url_prefix(&["http://foobar/baz"])),
                ..Default::default()
            }],
            ..Default::default()
        },
        "/api/v1/write",
        false,
    );
    // deny_paths excludes a subset of paths matched by src_paths
    f(
        &UserInfo {
            url_maps: vec![UrlMap {
                src_paths: regexs(&["/select/.*"]),
                deny_paths: regexs(&["/select/[^/]+/prometheus/api/v1/status/active_queries"]),
                url_prefix: Some(url_prefix(&["http://vmselect:8481"])),
                ..Default::default()
            }],
            ..Default::default()
        },
        "/select/0/prometheus/api/v1/status/active_queries",
        true,
    );
}

#[test]
fn merge_urls() {
    let f = |client_url: &str, backend_url: &str, drop_parts: i64, merge_query_args: &[&str], expected: &str| {
        let client_url = normalize_url(&Url::parse(client_url).unwrap());
        let backend_url = Url::parse(backend_url).unwrap();
        let args: Vec<_> = merge_query_args.iter().map(|s| s.to_string()).collect();
        assert_eq!(target_url::merge_urls(&backend_url, &client_url, drop_parts, &args).to_string(), expected);
    };

    f("http://foo:1234", "https://backend/foo/bar?baz=abc&de", 0, &[], "https://backend/foo/bar?baz=abc&de");
    f("http://foo:1234", "https://backend/foo/bar/?baz=abc&de", 0, &[], "https://backend/foo/bar/?baz=abc&de");
    f("https://foo:1234/", "https://backend/foo/bar?baz=abc&de", 0, &[], "https://backend/foo/bar?baz=abc&de");
    f(
        "https://foo:1234/",
        "http://backend:8888/foo/bar/?baz=abc&de",
        0,
        &[],
        "http://backend:8888/foo/bar/?baz=abc&de",
    );

    // merge paths
    f(
        "http://foo:1234/x/y?z=xxx",
        "https://backend/foo/bar?baz=abc&de",
        0,
        &[],
        "https://backend/foo/bar/x/y?baz=abc&de=&z=xxx",
    );

    // "hacky" url
    f(
        "http://foo:1234/../../x/../y?z=xxx",
        "https://backend/foo/bar?baz=abc&de",
        0,
        &[],
        "https://backend/foo/bar/y?baz=abc&de=&z=xxx",
    );

    // make sure that the client args are overridden by server args by default
    f(
        "http://foo:1234/x/y?password=hack&qqq=www",
        "https://backend/foo/bar?password=abc",
        0,
        &[],
        "https://backend/foo/bar/x/y?password=abc&qqq=www",
    );

    // allow overriding the selected query args
    f(
        "http://foo:1234/x/y?baz=xxx&qqq=www",
        "https://backend/foo/bar?baz=abc",
        0,
        &["baz"],
        "https://backend/foo/bar/x/y?baz=abc&baz=xxx&qqq=www",
    );
}
