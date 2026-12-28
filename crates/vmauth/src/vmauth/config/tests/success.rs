//! `TestParseAuthConfigSuccess` of `auth_config_test.go`.
use super::*;

#[test]
fn parse_auth_config_success() {
    let f = |s: &str, users: &[(String, UserInfo)], unauthorized_user: Option<UserInfo>| {
        let mut ac = parse_auth_config(s.as_bytes()).unwrap_or_else(|e| panic!("unexpected error: {e:#} for {s}"));
        let got = parse_auth_config_users(&mut ac).unwrap_or_else(|e| panic!("unexpected error: {e:#} for {s}"));
        assert_eq!(got.len(), users.len(), "{s}");
        for (token, info) in users {
            assert!(got.get(token).is_some_and(|u| u.info == *info), "unexpected user for {token} in {s}");
        }
        let got = ac.unauthorized_user.as_ref().map(|u| &u.info);
        assert!(got == unauthorized_user.as_ref(), "unexpected unauthorized_user in {s}");
    };

    // Empty config
    f("", &[], None);
    // Empty users
    f("users: []", &[], None);
    // Single user
    f(
        r"
users:
- username: foo
  password: bar
  url_prefix: http://aaa:343/bbb
  max_concurrent_requests: 5
  tls_insecure_skip_verify: true
",
        &[(
            basic_auth_token("foo", "bar"),
            UserInfo {
                username: "foo".to_owned(),
                password: "bar".to_owned(),
                url_prefix: Some(url_prefix(&["http://aaa:343/bbb"])),
                max_concurrent_requests: 5,
                tls_insecure_skip_verify: Some(true),
                ..Default::default()
            },
        )],
        None,
    );
    // Single user with auth_token
    f(
        r#"
users:
- auth_token: foo
  url_prefix: https://aaa:343/bbb
  max_concurrent_requests: 5
  tls_insecure_skip_verify: true
  tls_server_name: "foo.bar"
  tls_ca_file: "foo/bar"
  tls_cert_file: "foo/baz"
  tls_key_file: "foo/foo"
"#,
        &[(
            auth_token("foo"),
            UserInfo {
                auth_token: "foo".to_owned(),
                url_prefix: Some(url_prefix(&["https://aaa:343/bbb"])),
                max_concurrent_requests: 5,
                tls_insecure_skip_verify: Some(true),
                tls_server_name: "foo.bar".to_owned(),
                tls_ca_file: "foo/bar".to_owned(),
                tls_cert_file: "foo/baz".to_owned(),
                tls_key_file: "foo/foo".to_owned(),
                ..Default::default()
            },
        )],
        None,
    );
    // Multiple url_prefix entries
    f(
        r"
users:
- username: foo
  password: bar
  url_prefix:
  - http://node1:343/bbb
  - http://srv+node2:343/bbb
  tls_insecure_skip_verify: false
  retry_status_codes: [500, 501]
  load_balancing_policy: first_available
  merge_query_args: [foo, bar]
  drop_src_path_prefix_parts: 1
  discover_backend_ips: true
",
        &[(
            basic_auth_token("foo", "bar"),
            UserInfo {
                username: "foo".to_owned(),
                password: "bar".to_owned(),
                url_prefix: Some(url_prefix(&["http://node1:343/bbb", "http://srv+node2:343/bbb"])),
                tls_insecure_skip_verify: Some(false),
                retry_status_codes: Some(vec![500, 501]),
                load_balancing_policy: "first_available".to_owned(),
                merge_query_args: strings(&["foo", "bar"]),
                drop_src_path_prefix_parts: Some(1),
                discover_backend_ips: Some(true),
                ..Default::default()
            },
        )],
        None,
    );
    // Multiple users
    f(
        r"
users:
- username: foo
  url_prefix: http://foo
- username: bar
  url_prefix: https://bar/x/
",
        &[
            (
                basic_auth_token("foo", ""),
                UserInfo {
                    username: "foo".to_owned(),
                    url_prefix: Some(url_prefix(&["http://foo"])),
                    ..Default::default()
                },
            ),
            (
                basic_auth_token("bar", ""),
                UserInfo {
                    username: "bar".to_owned(),
                    url_prefix: Some(url_prefix(&["https://bar/x/"])),
                    ..Default::default()
                },
            ),
        ],
        None,
    );
    // non-empty URLMap
    let shared_user_info = || UserInfo {
        bearer_token: "foo".to_owned(),
        url_maps: vec![
            UrlMap {
                src_paths: regexs(&["/api/v1/query", "/api/v1/query_range", "/api/v1/label/[^./]+/.+"]),
                deny_paths: regexs(&["/api/v1/query_range"]),
                url_prefix: Some(url_prefix(&["http://vmselect/select/0/prometheus"])),
                ..Default::default()
            },
            UrlMap {
                src_hosts: regexs(&[r"foo\.bar", "baz:1234"]),
                src_paths: regexs(&["/api/v1/write"]),
                src_query_args: vec![query_arg("foo=b.+ar"), query_arg("baz=~.*x=y.+")],
                src_headers: vec![header("TenantID: 345")],
                url_prefix: Some(url_prefix(&[
                    "http://vminsert1/insert/0/prometheus",
                    "http://vminsert2/insert/0/prometheus",
                ])),
                headers_conf: HeadersConf {
                    request_headers: vec![header("foo: bar"), header("xxx:")],
                    ..Default::default()
                },
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    f(
        r#"
users:
- bearer_token: foo
  url_map:
  - src_paths: ["/api/v1/query","/api/v1/query_range","/api/v1/label/[^./]+/.+"]
    deny_paths: ["/api/v1/query_range"]
    url_prefix: http://vmselect/select/0/prometheus
  - src_paths: ["/api/v1/write"]
    src_hosts: ["foo\\.bar", "baz:1234"]
    src_query_args: ['foo=b.+ar', 'baz=~.*x=y.+']
    src_headers: ['TenantID: 345']
    url_prefix: ["http://vminsert1/insert/0/prometheus","http://vminsert2/insert/0/prometheus"]
    headers:
    - "foo: bar"
    - "xxx:"
"#,
        &[(bearer_auth_token("foo"), shared_user_info()), (basic_auth_token("foo", ""), shared_user_info())],
        None,
    );
    // Multiple users with the same name - this should work, since these users have different passwords
    f(
        r"
users:
- username: foo-same
  password: baz
  url_prefix: http://foo
- username: foo-same
  password: bar
  url_prefix: https://bar/x
",
        &[
            (
                basic_auth_token("foo-same", "baz"),
                UserInfo {
                    username: "foo-same".to_owned(),
                    password: "baz".to_owned(),
                    url_prefix: Some(url_prefix(&["http://foo"])),
                    ..Default::default()
                },
            ),
            (
                basic_auth_token("foo-same", "bar"),
                UserInfo {
                    username: "foo-same".to_owned(),
                    password: "bar".to_owned(),
                    url_prefix: Some(url_prefix(&["https://bar/x"])),
                    ..Default::default()
                },
            ),
        ],
        None,
    );
    // with default url
    f(
        r#"
users:
- bearer_token: foo
  url_map:
  - src_paths: ["/api/v1/query","/api/v1/query_range","/api/v1/label/[^./]+/.+"]
    url_prefix: http://vmselect/select/0/prometheus
  - src_paths: ["/api/v1/write"]
    url_prefix: ["http://vminsert1/insert/0/prometheus","http://vminsert2/insert/0/prometheus"]
    headers:
    - "foo: bar"
    - "xxx: y"
    keep_original_host: true
    load_balancing_policy: first_available
    merge_query_args: [foo, bar]
  default_url:
  - http://default1/select/0/prometheus
  - http://default2/select/0/prometheus
"#,
        &[
            (
                bearer_auth_token("foo"),
                UserInfo {
                    bearer_token: "foo".to_owned(),
                    url_maps: vec![
                        UrlMap {
                            src_paths: regexs(&["/api/v1/query", "/api/v1/query_range", "/api/v1/label/[^./]+/.+"]),
                            url_prefix: Some(url_prefix(&["http://vmselect/select/0/prometheus"])),
                            ..Default::default()
                        },
                        UrlMap {
                            src_paths: regexs(&["/api/v1/write"]),
                            url_prefix: Some(url_prefix(&[
                                "http://vminsert1/insert/0/prometheus",
                                "http://vminsert2/insert/0/prometheus",
                            ])),
                            headers_conf: HeadersConf {
                                request_headers: vec![header("foo: bar"), header("xxx: y")],
                                keep_original_host: Some(true),
                                ..Default::default()
                            },
                            load_balancing_policy: "first_available".to_owned(),
                            merge_query_args: strings(&["foo", "bar"]),
                            ..Default::default()
                        },
                    ],
                    default_url: Some(url_prefix(&[
                        "http://default1/select/0/prometheus",
                        "http://default2/select/0/prometheus",
                    ])),
                    ..Default::default()
                },
            ),
            (
                basic_auth_token("foo", ""),
                UserInfo {
                    bearer_token: "foo".to_owned(),
                    url_maps: vec![
                        UrlMap {
                            src_paths: regexs(&["/api/v1/query", "/api/v1/query_range", "/api/v1/label/[^./]+/.+"]),
                            url_prefix: Some(url_prefix(&["http://vmselect/select/0/prometheus"])),
                            ..Default::default()
                        },
                        UrlMap {
                            src_paths: regexs(&["/api/v1/write"]),
                            url_prefix: Some(url_prefix(&[
                                "http://vminsert1/insert/0/prometheus",
                                "http://vminsert2/insert/0/prometheus",
                            ])),
                            headers_conf: HeadersConf {
                                request_headers: vec![header("foo: bar"), header("xxx: y")],
                                keep_original_host: Some(true),
                                ..Default::default()
                            },
                            load_balancing_policy: "first_available".to_owned(),
                            merge_query_args: strings(&["foo", "bar"]),
                            ..Default::default()
                        },
                    ],
                    default_url: Some(url_prefix(&[
                        "http://default1/select/0/prometheus",
                        "http://default2/select/0/prometheus",
                    ])),
                    ..Default::default()
                },
            ),
        ],
        None,
    );
    // With metric_labels
    f(
        r#"
users:
- username: foo-same
  password: baz
  url_prefix: http://foo
  metric_labels:
    dc: eu
    team: dev
  keep_original_host: true
- username: foo-same
  password: bar
  url_prefix: https://bar/x
  metric_labels:
    backend_env: test
    team: accounting
  headers:
  - "foo: bar"
  response_headers:
  - "Abc: def"
"#,
        &[
            (
                basic_auth_token("foo-same", "baz"),
                UserInfo {
                    username: "foo-same".to_owned(),
                    password: "baz".to_owned(),
                    url_prefix: Some(url_prefix(&["http://foo"])),
                    metric_labels: labels(&[("dc", "eu"), ("team", "dev")]),
                    headers_conf: HeadersConf { keep_original_host: Some(true), ..Default::default() },
                    ..Default::default()
                },
            ),
            (
                basic_auth_token("foo-same", "bar"),
                UserInfo {
                    username: "foo-same".to_owned(),
                    password: "bar".to_owned(),
                    url_prefix: Some(url_prefix(&["https://bar/x"])),
                    metric_labels: labels(&[("backend_env", "test"), ("team", "accounting")]),
                    headers_conf: HeadersConf {
                        request_headers: vec![header("foo: bar")],
                        response_headers: vec![header("Abc: def")],
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
        ],
        None,
    );
    // unauthorized_user
    f(
        r#"
unauthorized_user:
  merge_query_args: [extra_filters]
  url_map:
  - src_paths: ["/select/.+"]
    url_prefix: 'http://victoria-logs:9428/?extra_filters={env="prod"}'
"#,
        &[],
        Some(UserInfo {
            merge_query_args: strings(&["extra_filters"]),
            url_maps: vec![UrlMap {
                src_paths: regexs(&["/select/.+"]),
                url_prefix: Some(url_prefix(&[r#"http://victoria-logs:9428/?extra_filters={env="prod"}"#])),
                ..Default::default()
            }],
            ..Default::default()
        }),
    );
    // skip user info with jwt, it is parsed by parseJWTUsers
    f(
        r"
users:
- username: foo
  password: bar
  url_prefix: http://aaa:343/bbb
- jwt: {skip_verify: true}
  url_prefix: http://aaa:343/bbb
",
        &[(
            basic_auth_token("foo", "bar"),
            UserInfo {
                username: "foo".to_owned(),
                password: "bar".to_owned(),
                url_prefix: Some(url_prefix(&["http://aaa:343/bbb"])),
                ..Default::default()
            },
        )],
        None,
    );
    // Multiple users with access logs enabled
    f(
        r#"
users:
- username: foo
  url_prefix: http://foo
  access_log: {}
- username: bar
  url_prefix: https://bar/x/
  access_log:
    headers:
      - "Accept-Encoding"
    filters:
      skip_status_codes: [404]
"#,
        &[
            (
                basic_auth_token("foo", ""),
                UserInfo {
                    username: "foo".to_owned(),
                    url_prefix: Some(url_prefix(&["http://foo"])),
                    access_log: Some(access_log(&[], &[])),
                    ..Default::default()
                },
            ),
            (
                basic_auth_token("bar", ""),
                UserInfo {
                    username: "bar".to_owned(),
                    url_prefix: Some(url_prefix(&["https://bar/x/"])),
                    access_log: Some(access_log(&["Accept-Encoding"], &[404])),
                    ..Default::default()
                },
            ),
        ],
        None,
    );
}
