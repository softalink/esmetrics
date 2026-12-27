//! The config tables of `auth_config_test.go`.
use super::*;

#[test]
fn parse_auth_config_failure() {
    let f = |s: &str| {
        let Ok(mut ac) = parse_auth_config(s.as_bytes()) else { return };
        assert!(parse_auth_config_users(&mut ac).is_err(), "expecting an error for {s}");
    };

    // Invalid entry
    f("foobar");
    f("foobar: baz");
    // Missing url_prefix
    f(r"
users:
- username: foo
");
    // Invalid url_prefix
    f(r"
users:
- username: foo
  url_prefix: bar
");
    f(r"
users:
- username: foo
  url_prefix: ftp://bar
");
    f(r"
users:
- username: foo
  url_prefix: //bar
");
    f(r"
users:
- username: foo
  url_prefix: http:///bar
");
    f(r"
users:
- username: foo
  url_prefix:
    bar: baz
");
    f(r"
users:
- username: foo
  url_prefix:
  - [foo]
");
    // Invalid headers
    f(r"
users:
- username: foo
  url_prefix: http://foo.bar
  headers: foobar
");
    // Invalid keep_original_host value
    f(r"
users:
- username: foo
  url_prefix: http://foo.bar
  keep_original_host: foobar
");
    // empty url_prefix
    f(r"
users:
- username: foo
  url_prefix: []
");
    // auth_token and username in a single config
    f(r"
users:
- auth_token: foo
  username: bbb
  url_prefix: http://foo.bar
");
    // auth_token and bearer_token in a single config
    f(r"
users:
- auth_token: foo
  bearer_token: bbb
  url_prefix: http://foo.bar
");
    // Username and bearer_token in a single config
    f(r"
users:
- username: foo
  bearer_token: bbb
  url_prefix: http://foo.bar
");
    // Bearer_token and password in a single config
    f(r"
users:
- password: foo
  bearer_token: bbb
  url_prefix: http://foo.bar
");
    // Duplicate users
    f(r"
users:
- username: foo
  url_prefix: http://foo.bar
- username: bar
  url_prefix: http://xxx.yyy
- username: foo
  url_prefix: https://sss.sss
");
    // Duplicate users
    f(r"
users:
- username: foo
  password: bar
  url_prefix: http://foo.bar
- username: bar
  url_prefix: http://xxx.yyy
- username: foo
  password: bar
  url_prefix: https://sss.sss
");
    // Duplicate bearer_tokens
    f(r"
users:
- bearer_token: foo
  url_prefix: http://foo.bar
- username: bar
  url_prefix: http://xxx.yyy
- bearer_token: foo
  url_prefix: https://sss.sss
");
    // Missing url_prefix in url_map
    f(r#"
users:
- username: a
  url_map:
  - src_paths: ["/foo/bar"]
"#);
    f(r#"
users:
- username: a
  url_map:
  - src_hosts: ["foobar"]
"#);
    // Invalid url_prefix in url_map
    f(r#"
users:
- username: a
  url_map:
  - src_paths: ["/foo/bar"]
    url_prefix: foo.bar
"#);
    f(r#"
users:
- username: a
  url_map:
  - src_hosts: ["foobar"]
    url_prefix: foo.bar
"#);
    // empty url_prefix in url_map
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foo/bar']
    url_prefix: []
");
    f(r"
users:
- username: a
  url_map:
  - src_phosts: ['foobar']
    url_prefix: []
");
    // Missing src_paths and src_hosts in url_map
    f(r"
users:
- username: a
  url_map:
  - url_prefix: http://foobar
");
    // deny_paths without src_paths, src_hosts, src_query_args or src_headers
    f(r"
users:
- username: a
  url_map:
  - deny_paths: ['/admin']
    url_prefix: http://foobar
");
    // Invalid regexp in src_paths
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['fo[obar']
    url_prefix: http://foobar
");
    // Invalid regexp in src_hosts
    f(r"
users:
- username: a
  url_map:
  - src_hosts: ['fo[obar']
    url_prefix: http://foobar
");
    // Invalid regexp in deny_paths
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foo']
    deny_paths: ['fo[obar']
    url_prefix: http://foobar
");
    // null entries
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foo']
    deny_paths: [null, null]
    url_prefix: http://foobar
");
    f(r"
users:
- username: a
  url_map:
  - src_paths: [null]
    url_prefix: http://foobar
");
    f(r"
users:
- username: a
  url_map:
  - src_hosts: [null]
    url_prefix: http://foobar
");
    f(r"
users:
- username: a
  url_map:
  - src_query_args: [null]
    url_prefix: http://foobar
");
    // src_query_args without '=' separator
    f(r#"
users:
- username: a
  url_map:
  - src_query_args: ["foo"]
    url_prefix: http://foobar
"#);
    f(r"
users:
- username: a
  url_map:
  - src_headers: [null]
    url_prefix: http://foobar
");
    f(r"
users:
- username: a
  url_prefix: http://foobar
  headers: [null]
");
    f(r"
unauthorized_user:
  url_prefix: http://foobar
  response_headers: [null]
");
    // Invalid src_query_args
    f(r"
users:
- username: a
  url_map:
  - src_query_args: abc
    url_prefix: http://foobar
");
    // Invalid src_headers
    f(r"
users:
- username: a
  url_map:
  - src_headers: abc
    url_prefix: http://foobar
");
    // src_query_args_match_all without src_query_args
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foobar']
    src_query_args_match_all: true
    url_prefix: http://foobar
");
    // src_headers_match_all without src_headers
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foobar']
    src_headers_match_all: true
    url_prefix: http://foobar
");
    // Invalid headers in url_map (missing ':')
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foobar']
    url_prefix: http://foobar
    headers:
    - foobar
");
    // Invalid headers in url_map (dictionary instead of array)
    f(r"
users:
- username: a
  url_map:
  - src_paths: ['/foobar']
    url_prefix: http://foobar
    headers:
      aaa: bbb
");
    // Invalid metric label name
    f(r"
users:
- username: foo
  url_prefix: http://foo.bar
  metric_labels:
    not-prometheus-compatible: value
");
    // placeholder in url_prefix
    f(r"
users:
- username: foo
  password: bar
  url_prefix: 'http://ahost/{{a_placeholder}}/foobar'
");
    // placeholder in a header
    f(r"
users:
- username: foo
  password: bar
  headers:
  - 'X-Foo: {{a_placeholder}}'
  url_prefix: 'http://ahost'
");
    // placeholder in url_prefix
    f(r"
users:
- username: foo
  password: bar
  url_prefix: 'http://ahost/{{a_placeholder}}/foobar'
");
    // placeholder in a header in url_map
    f(r#"
users:
- username: foo
  password: bar
  url_map:
    - src_paths: ["/select/.*"]
      headers:
        - 'X-Foo: {{a_placeholder}}'
      url_prefix: 'http://ahost'
"#);
    // placeholder in a header in url_map
    f(r#"
users:
- username: foo
  password: bar
  url_map:
    - src_paths: ["/select/.*"]
      url_prefix: 'http://ahost/{{a_placeholder}}/foobar'
"#);
}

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
