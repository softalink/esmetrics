//! `TestCreateTargetURLSuccess` of `target_url_test.go`.
use esm_http::headers::Headers;
use esm_http::url::Url;

use super::super::config::tests::{header, query_arg, regexs, url_prefix};
use super::super::config::{Header, HeadersConf, UrlMap, UserInfo};
use super::super::target_url::{Route, merge_urls, normalize_url};
use super::super::url_prefix::LoadBalancingPolicy;

fn headers_to_string(headers: &[Header]) -> String {
    headers.iter().map(|h| format!("{}: {}", h.name, h.value)).collect::<Vec<_>>().join("\n")
}

#[test]
fn create_target_url_success() {
    #[allow(clippy::too_many_arguments)] // As in Go.
    fn f(
        ui: &mut UserInfo,
        request_uri: &str,
        expected_target: &str,
        expected_request_headers: &str,
        expected_response_headers: &str,
        expected_retry_status_codes: Option<&[i64]>,
        expected_load_balancing_policy: &str,
        expected_drop_src_path_prefix_parts: i64,
    ) {
        ui.init_urls().unwrap();
        let u = normalize_url(&Url::parse(request_uri).unwrap());
        let Route::Found(up, hc) = ui.route(&u, &u.host, &Headers::new()) else {
            panic!("cannot match available backend for {request_uri:?}");
        };
        let bu = up.backend_url().unwrap();
        let target = merge_urls(&bu.url, &u, up.drop_src_path_prefix_parts, &up.merge_query_args);
        assert_eq!(target.to_string(), expected_target);
        assert_eq!(headers_to_string(&hc.request_headers), expected_request_headers);
        assert_eq!(headers_to_string(&hc.response_headers), expected_response_headers);
        assert_eq!(up.retry_status_codes.as_deref(), expected_retry_status_codes);
        assert_eq!(up.load_balancing_policy, LoadBalancingPolicy::parse(expected_load_balancing_policy).unwrap());
        assert_eq!(up.drop_src_path_prefix_parts, expected_drop_src_path_prefix_parts);
    }

    // Simple routing with `url_prefix`
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar"])), ..Default::default() },
        "",
        "http://foo.bar",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar"])), ..Default::default() },
        "/",
        "http://foo.bar",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar"])), ..Default::default() },
        "http://aaa///",
        "http://foo.bar",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/"])), ..Default::default() },
        "/",
        "http://foo.bar/",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/"])), ..Default::default() },
        "/x",
        "http://foo.bar/x",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/"])), ..Default::default() },
        "/x/",
        "http://foo.bar/x/",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/"])), ..Default::default() },
        "http://abc///x/",
        "http://foo.bar/x/",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/"])), ..Default::default() },
        "http://foo//x",
        "http://foo.bar/x",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/baz"])), ..Default::default() },
        "",
        "http://foo.bar/baz",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/baz"])), ..Default::default() },
        "/",
        "http://foo.bar/baz",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/x/"])), ..Default::default() },
        "/abc",
        "http://foo.bar/x/abc",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/x/"])), ..Default::default() },
        "/abc/",
        "http://foo.bar/x/abc/",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo {
            url_prefix: Some(url_prefix(&["http://foo.bar"])),
            headers_conf: HeadersConf {
                request_headers: vec![header("bb: aaa")],
                response_headers: vec![header("x: y")],
                ..Default::default()
            },
            retry_status_codes: Some(vec![503, 501]),
            load_balancing_policy: "first_available".to_owned(),
            drop_src_path_prefix_parts: Some(2),
            ..Default::default()
        },
        "/a/b/c",
        "http://foo.bar/c",
        "bb: aaa",
        "x: y",
        Some(&[503, 501]),
        "first_available",
        2,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/federate"])), ..Default::default() },
        "/",
        "http://foo.bar/federate",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar"])), ..Default::default() },
        "a/b?c=d",
        "http://foo.bar/a/b?c=d",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar"])), ..Default::default() },
        "/a/b?c=d",
        "http://foo.bar/a/b?c=d",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar/"])), ..Default::default() },
        "/a/b?c=d",
        "http://foo.bar/a/b?c=d",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["https://sss:3894/x/y"])), ..Default::default() },
        "/z",
        "https://sss:3894/x/y/z",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["https://sss:3894/x/y"])), ..Default::default() },
        "/../../aaa",
        "https://sss:3894/x/y/aaa",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["https://sss:3894/x/y"])), ..Default::default() },
        "/./asd/../../aaa?a=d&s=s/../d",
        "https://sss:3894/x/y/aaa?a=d&s=s%2F..%2Fd",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    // Complex routing with `url_map`
    let mut ui = UserInfo {
        url_maps: vec![
            UrlMap {
                src_hosts: regexs(&["host42"]),
                src_paths: regexs(&["/vmsingle/api/v1/query"]),
                src_query_args: vec![query_arg("db=foo")],
                url_prefix: Some(url_prefix(&["http://vmselect/0/prometheus"])),
                headers_conf: HeadersConf {
                    request_headers: vec![header("xx: aa"), header("yy: asdf")],
                    response_headers: vec![header("qwe: rty")],
                    ..Default::default()
                },
                retry_status_codes: Some(vec![503, 500, 501]),
                load_balancing_policy: "first_available".to_owned(),
                drop_src_path_prefix_parts: Some(1),
                ..Default::default()
            },
            UrlMap {
                src_paths: regexs(&["/api/v1/write"]),
                url_prefix: Some(url_prefix(&["http://vminsert/0/prometheus"])),
                retry_status_codes: Some(vec![]),
                drop_src_path_prefix_parts: Some(0),
                ..Default::default()
            },
            UrlMap {
                src_paths: regexs(&["/metrics"]),
                url_prefix: Some(url_prefix(&["http://metrics-server"])),
                ..Default::default()
            },
        ],
        url_prefix: Some(url_prefix(&["http://default-server"])),
        headers_conf: HeadersConf {
            request_headers: vec![header("bb: aaa")],
            response_headers: vec![header("x: y")],
            ..Default::default()
        },
        retry_status_codes: Some(vec![502]),
        drop_src_path_prefix_parts: Some(2),
        ..Default::default()
    };
    f(
        &mut ui,
        "http://host42/vmsingle/api/v1/query?query=up&db=foo",
        "http://vmselect/0/prometheus/api/v1/query?db=foo&query=up",
        r"xx: aa
yy: asdf",
        "qwe: rty",
        Some(&[503, 500, 501]),
        "first_available",
        1,
    );
    f(
        &mut ui,
        "http://host123/vmsingle/api/v1/query?query=up",
        "http://default-server/v1/query?query=up",
        "bb: aaa",
        "x: y",
        Some(&[502]),
        "least_loaded",
        2,
    );
    f(
        &mut ui,
        "https://foo-host/api/v1/write",
        "http://vminsert/0/prometheus/api/v1/write",
        "",
        "",
        Some(&[]),
        "least_loaded",
        0,
    );
    f(
        &mut ui,
        "https://foo-host/foo/bar/api/v1/query_range",
        "http://default-server/api/v1/query_range",
        "bb: aaa",
        "x: y",
        Some(&[502]),
        "least_loaded",
        2,
    );
    f(&mut ui, "https://foo-host/metrics", "http://metrics-server", "", "", Some(&[502]), "least_loaded", 2);
    // Complex routing with `url_map` without global url_prefix
    let mut ui = UserInfo {
        url_maps: vec![
            UrlMap {
                src_paths: regexs(&["/api/v1/write"]),
                url_prefix: Some(url_prefix(&["http://vminsert/0/prometheus"])),
                retry_status_codes: Some(vec![]),
                drop_src_path_prefix_parts: Some(0),
                ..Default::default()
            },
            UrlMap {
                src_paths: regexs(&["/metrics/a/b"]),
                url_prefix: Some(url_prefix(&["http://metrics-server"])),
                ..Default::default()
            },
        ],
        headers_conf: HeadersConf {
            request_headers: vec![header("bb: aaa")],
            response_headers: vec![header("x: y")],
            ..Default::default()
        },
        retry_status_codes: Some(vec![502]),
        drop_src_path_prefix_parts: Some(2),
        ..Default::default()
    };
    f(
        &mut ui,
        "https://foo-host/api/v1/write",
        "http://vminsert/0/prometheus/api/v1/write",
        "",
        "",
        Some(&[]),
        "least_loaded",
        0,
    );
    f(&mut ui, "https://foo-host/metrics/a/b", "http://metrics-server/b", "", "", Some(&[502]), "least_loaded", 2);
    // `deny_paths` excludes a subset of paths matched by `src_paths`
    let mut ui = UserInfo {
        url_maps: vec![UrlMap {
            src_paths: regexs(&["/select/.*"]),
            deny_paths: regexs(&["/select/[^/]+/prometheus/api/v1/status/active_queries"]),
            url_prefix: Some(url_prefix(&["http://vmselect:8481"])),
            ..Default::default()
        }],
        ..Default::default()
    };
    f(
        &mut ui,
        "/select/0/prometheus/api/v1/query?query=up",
        "http://vmselect:8481/select/0/prometheus/api/v1/query?query=up",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    // Complex routing regexp paths in `url_map`
    let mut ui = UserInfo {
        url_maps: vec![
            UrlMap {
                src_paths: regexs(&["/api/v1/query(_range)?", "/api/v1/label/[^/]+/values"]),
                url_prefix: Some(url_prefix(&["http://vmselect/0/prometheus"])),
                ..Default::default()
            },
            UrlMap {
                src_paths: regexs(&["/api/v1/write"]),
                url_prefix: Some(url_prefix(&["http://vminsert/0/prometheus"])),
                ..Default::default()
            },
            UrlMap {
                src_hosts: regexs(&[r"vmui\..+"]),
                url_prefix: Some(url_prefix(&["http://vmui.host:1234/vmui/"])),
                ..Default::default()
            },
        ],
        url_prefix: Some(url_prefix(&["http://default-server"])),
        ..Default::default()
    };
    f(
        &mut ui,
        "/api/v1/query?query=up",
        "http://vmselect/0/prometheus/api/v1/query?query=up",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut ui,
        "/api/v1/query_range?query=up",
        "http://vmselect/0/prometheus/api/v1/query_range?query=up",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut ui,
        "/api/v1/label/foo/values",
        "http://vmselect/0/prometheus/api/v1/label/foo/values",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(&mut ui, "/api/v1/write", "http://vminsert/0/prometheus/api/v1/write", "", "", None, "least_loaded", 0);
    f(&mut ui, "/api/v1/foo/bar", "http://default-server/api/v1/foo/bar", "", "", None, "least_loaded", 0);
    f(
        &mut ui,
        "https://vmui.foobar.com/a/b?c=d",
        "http://vmui.host:1234/vmui/a/b?c=d",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo { url_prefix: Some(url_prefix(&["http://foo.bar?extra_label=team=dev"])), ..Default::default() },
        "/api/v1/query",
        "http://foo.bar/api/v1/query?extra_label=team=dev",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut UserInfo {
            url_prefix: Some(url_prefix(&["http://foo.bar?extra_label=team=mobile"])),
            ..Default::default()
        },
        "/api/v1/query?extra_label=team=dev",
        "http://foo.bar/api/v1/query?extra_label=team%3Dmobile",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    // Complex routing regexp query args in `url_map`
    let mut ui = UserInfo {
        url_maps: vec![
            UrlMap {
                src_paths: regexs(&["/api/v1/query"]),
                src_query_args: vec![query_arg(r#"query=~.*{.*env="dev".*}*."#)],
                url_prefix: Some(url_prefix(&["http://vmselect/0/prometheus"])),
                ..Default::default()
            },
            UrlMap {
                src_paths: regexs(&["/api/v1/query"]),
                src_query_args: vec![query_arg(r#"query=~.*{.*env="prod".*}.*"#)],
                url_prefix: Some(url_prefix(&["http://vmselect/1/prometheus"])),
                ..Default::default()
            },
        ],
        url_prefix: Some(url_prefix(&["http://default-server"])),
        ..Default::default()
    };
    f(
        &mut ui,
        r#"/api/v1/query?query=up{env="prod"}"#,
        "http://vmselect/1/prometheus/api/v1/query?query=up%7Benv%3D%22prod%22%7D",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut ui,
        r#"/api/v1/query?query=up{foo="bar",env="dev",pod!=""}"#,
        "http://vmselect/0/prometheus/api/v1/query?query=up%7Bfoo%3D%22bar%22%2Cenv%3D%22dev%22%2Cpod%21%3D%22%22%7D",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
    f(
        &mut ui,
        r#"/api/v1/query?query=up{foo="bar"}"#,
        "http://default-server/api/v1/query?query=up%7Bfoo%3D%22bar%22%7D",
        "",
        "",
        None,
        "least_loaded",
        0,
    );
}
