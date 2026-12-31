//! `TestParseAuthConfigFailure` of `auth_config_test.go`.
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
