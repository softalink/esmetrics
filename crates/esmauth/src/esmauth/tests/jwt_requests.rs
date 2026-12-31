//! `TestJWTRequestHandler` of `main_test.go`.
use esm_runtime::clock;
use serde_json::json;

use super::*;

fn handler(r: &BackendRequest) -> BackendResponse {
    let mut query: Vec<_> = r.query().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    query.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = format!("path: {}\nquery:\n", r.path());
    out.extend(query.iter().map(|(k, v)| format!("    {k}={v}\n")));
    out += "headers:\n";
    for name in ["AccountID", "ProjectID"] {
        if !r.header(name).is_empty() {
            out += &format!("    {name}={}\n", r.header(name));
        }
    }
    BackendResponse::text(out)
}

fn f(config: &str, request_url: &str, headers: &[(&str, &str)], expected: &str) {
    let backend = Backend::start(handler);
    let gateway = gateway(&config.replace("{BACKEND}", &backend.url()));
    let mut r = Request::new("GET", request_url).unwrap();
    for (name, value) in headers {
        r.headers.set(name, value);
    }
    let response = serve(&gateway, &mut r);
    assert_eq!(response.trim(), expected.replace("{BACKEND}", &backend.url()).trim(), "{config}");
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[test]
fn jwt_request_handler() {
    let jt = TokenTester::new();
    let key = &jt.quoted_public_key();
    let simple_config = format!(
        "
users:
- jwt:
    public_keys:
    - {key}
  url_prefix: {{BACKEND}}/foo"
    );
    let exp = clock::now_secs() + 600;
    let vm_access = json!({
        "metrics_account_id": 123,
        "metrics_project_id": 234,
        "metrics_extra_labels": ["label1=value1", "label2=value2"],
        "metrics_extra_filters": [r#"{label3="value3"}"#, r#"{label4="value4"}"#],
        "logs_account_id": 345,
        "logs_project_id": 456,
        "logs_extra_filters": [r#"{"namespace":"my-app","env":"prod"}"#],
        "logs_extra_stream_filters": [r#"{"team":"dev"}"#],
    });
    // Go encodes the missing claims as `null`.
    let no_vm_access_claim_token = jt.token(&json!(null), true);
    let minimal_token = jt.token(&json!({"exp": exp, "vm_access": {}}), true);
    let expired_token = jt.token(&json!({"exp": 10, "vm_access": {}}), true);
    let invalid_signature_token = jt.token(&json!({"exp": exp, "vm_access": {}}), false);
    // token without vm_access claim, but with a custom claim usable for routing
    let role_token = jt.token(&json!({"exp": exp, "role": "admin"}), true);
    let full_token = jt.token(&json!({"exp": exp, "vm_access": vm_access}), true);
    let nested_token = jt.token(
        &json!({
            "exp": exp,
            "team": "dev",
            "nested": {
                "department_id": 0,
                "scopes": ["metrics", "logs"],
                "team_permissions": {"read": 0, "write": 1},
            },
            "vm_access": vm_access,
        }),
        true,
    );

    // missing authorization
    f(
        &simple_config,
        "http://some-host.com/abc",
        &[],
        r#"
statusCode=401
Www-Authenticate: Basic realm="Restricted"
missing 'Authorization' request header"#,
    );
    // token without vm_access claim
    f(
        &simple_config,
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&no_vm_access_claim_token))],
        r"
statusCode=401
Unauthorized",
    );
    // token without vm_access claim should fall through to unauthorized_user
    f(
        &r"
unauthorized_user:
  url_prefix: {BACKEND}/bar
users:
- jwt:
    public_keys:
    - {KEY}
    match_claims:
      role: admin
  url_prefix: {BACKEND}/foo"
            .replace("{KEY}", key),
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&no_vm_access_claim_token))],
        r"
statusCode=200
path: /bar/abc
query:
headers:",
    );
    // token without vm_access claim is accepted when default_vm_access_claim configured
    f(
        &r"
users:
- jwt:
    public_keys:
    - {KEY}
    default_vm_access_claim:
      metrics_account_id: 10
      metrics_project_id: 10
    match_claims:
      role: admin
  url_prefix: {BACKEND}/foo"
            .replace("{KEY}", key),
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&role_token))],
        r"
statusCode=200
path: /foo/abc
query:
headers:",
    );
    // expired token
    f(
        &simple_config,
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&expired_token))],
        r"
statusCode=401
Unauthorized",
    );
    // invalid signature token
    f(
        &simple_config,
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&invalid_signature_token))],
        r"
statusCode=401
Unauthorized",
    );
    // invalid signature token and skip verify
    f(
        r"
users:
- jwt:
    skip_verify: true
  url_prefix: {BACKEND}/foo",
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&invalid_signature_token))],
        r"
statusCode=200
path: /foo/abc
query:
headers:",
    );
    // token with default valid vm_access claim
    f(
        &simple_config,
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&minimal_token))],
        r"
statusCode=200
path: /foo/abc
query:
headers:",
    );
    // jwt token used but no matching user with JWT token in config
    f(
        r"
users:
- password: a-password
  username: a-user
  url_prefix: {BACKEND}/foo",
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&minimal_token))],
        r"
statusCode=401
Unauthorized",
    );
    // jwt-authenticated user hitting an unmatched path
    f(
        &r#"
users:
# non-jwt user is important for this test case
- username: some-user
  password: secret
  url_prefix: {BACKEND}/other
- jwt:
    public_keys:
    - {KEY}
  url_map:
  - src_paths:
    - "/api/v1/query"
    url_prefix: {BACKEND}/foo"#
            .replace("{KEY}", key),
        "http://some-host.com/unmatched-path",
        &[("Authorization", &bearer(&minimal_token))],
        r#"
statusCode=400
user jwt missing route for "http://some-host.com/unmatched-path""#,
    );
    // auth with key from file
    let dir = tempfile::tempdir().unwrap();
    let public_key_file = dir.path().join("a_public_key.pem");
    std::fs::write(&public_key_file, jt.public_key_pem).unwrap();
    let public_key_file = public_key_file.to_str().unwrap();
    f(
        &r"
users:
- jwt:
    public_key_files:
    - {KEY}
  url_prefix: {BACKEND}/foo"
            .replace("{KEY}", &format!("{public_key_file:?}")),
        "http://some-host.com/abc",
        &[("Authorization", &bearer(&minimal_token))],
        r"
statusCode=200
path: /foo/abc
query:
headers:",
    );
    // ---- VictoriaMetrics specific tests ----
    // extra_label and extra_filters dropped if empty in vm_access claim
    f(&r"
users:
- jwt:
    public_keys:
    - {KEY}
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/?extra_label={{.MetricsExtraLabels}}&extra_filters={{.MetricsExtraFilters}}".replace("{KEY}", key), "http://some-host.com/api/v1/query", &[("Authorization", &bearer(&minimal_token))], r"
statusCode=200
path: /select/0:0/api/v1/query
query:
headers:");
    // extra_label and extra_filters set if present in vm_access claim
    f(&r"
users:
- jwt:
    public_keys:
    - {KEY}
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/?extra_label={{.MetricsExtraLabels}}&extra_filters={{.MetricsExtraFilters}}".replace("{KEY}", key), "http://some-host.com/api/v1/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters={label3="value3"}
    extra_filters={label4="value4"}
    extra_label=label1=value1
    extra_label=label2=value2
headers:"#);
    // test header injection and URL templating with individual placeholders
    f(
        &r#"
users:
- jwt:
    public_keys:
    - {KEY}
  url_prefix: {BACKEND}/select/{{.MetricsAccountID}}/{{.MetricsProjectID}}
  headers:
  - "AccountID: {{.MetricsAccountID}}"
  - "ProjectID: {{.MetricsProjectID}}""#
            .replace("{KEY}", key),
        "http://some-host.com/api/v1/query",
        &[("Authorization", &bearer(&full_token))],
        r"
statusCode=200
path: /select/123/234/api/v1/query
query:
headers:
    AccountID=123
    ProjectID=234",
    );
    // extra_label and extra_filters from vm_access claim merged with statically defined
    f(&r"
users:
- jwt:
    public_keys:
    - {KEY}
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/?extra_label=aStaticLabel&extra_filters=aStaticFilter&extra_label={{.MetricsExtraLabels}}&extra_filters={{.MetricsExtraFilters}}".replace("{KEY}", key), "http://some-host.com/api/v1/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters=aStaticFilter
    extra_filters={label3="value3"}
    extra_filters={label4="value4"}
    extra_label=aStaticLabel
    extra_label=label1=value1
    extra_label=label2=value2
headers:"#);
    // extra_labels and extra_filters set from vm_access claim should override user provided query args
    f(&r"
users:
- jwt:
    public_keys:
    - {KEY}
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/?extra_label={{.MetricsExtraLabels}}&extra_filters={{.MetricsExtraFilters}}".replace("{KEY}", key), "http://some-host.com/api/v1/query?extra_label=userProvidedLabel&extra_filters=userProvidedFilter", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters={label3="value3"}
    extra_filters={label4="value4"}
    extra_label=label1=value1
    extra_label=label2=value2
headers:"#);
    // merge user provided query args with extra_labels and extra_filters from vm_access claim
    f(&r"
users:
- jwt:
    public_keys:
    - {KEY}
  merge_query_args: [extra_filters, extra_label]
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/?extra_label={{.MetricsExtraLabels}}&extra_filters={{.MetricsExtraFilters}}".replace("{KEY}", key), "http://some-host.com/api/v1/query?extra_label=userProvidedLabel&extra_filters=userProvidedFilter", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters={label3="value3"}
    extra_filters={label4="value4"}
    extra_filters=userProvidedFilter
    extra_label=label1=value1
    extra_label=label2=value2
    extra_label=userProvidedLabel
headers:"#);
    // pass user provided query args if vm_access claim has no extra_labels and extra_filters
    f(
        &r"
users:
- jwt:
    public_keys:
    - {KEY}
  merge_query_args: [extra_filters, extra_label]
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/"
            .replace("{KEY}", key),
        "http://some-host.com/api/v1/query?extra_label=userProvidedLabel&extra_filters=userProvidedFilter",
        &[("Authorization", &bearer(&full_token))],
        r"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters=userProvidedFilter
    extra_label=userProvidedLabel
headers:",
    );
    // pass user provided query args if vm_access claim has no extra_labels and extra_filters
    f(
        &r"
users:
- jwt:
    public_keys:
    - {KEY}
  url_prefix: {BACKEND}/select/{{.MetricsTenant}}/"
            .replace("{KEY}", key),
        "http://some-host.com/api/v1/query?extra_label=userProvidedLabel&extra_filters=userProvidedFilter",
        &[("Authorization", &bearer(&full_token))],
        r"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters=userProvidedFilter
    extra_label=userProvidedLabel
headers:",
    );
    // placeholders in url_map
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  url_map:
    - src_paths: ["/api/.*"]
      url_prefix: {BACKEND}/select/{{.MetricsTenant}}/?extra_label={{.MetricsExtraLabels}}&extra_filters={{.MetricsExtraFilters}}"#.replace("{KEY}", key), "http://some-host.com/api/v1/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/123:234/api/v1/query
query:
    extra_filters={label3="value3"}
    extra_filters={label4="value4"}
    extra_label=label1=value1
    extra_label=label2=value2
headers:"#);
    // ---- VictoriaLogs specific tests ----
    // tenant headers not overwritten if set statically
    // extra_filters extra_stream_filters dropped if empty in vm_access claim
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: 555"
    - "ProjectID: 666"
  url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query", &[("Authorization", &bearer(&minimal_token))], r"
statusCode=200
path: /select/logsql/query
query:
headers:
    AccountID=555
    ProjectID=666");
    // tenant headers are overwritten if set as placeholders
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: {{.LogsAccountID}}"
    - "ProjectID: {{.LogsProjectID}}"
  url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query", &[("Authorization", &bearer(&minimal_token))], r"
statusCode=200
path: /select/logsql/query
query:
headers:
    AccountID=0
    ProjectID=0");
    // tenant headers are overwritten if set as placeholders
    // extra_filters extra_stream_filters from vm_access claim merged with statically defined
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: {{.LogsAccountID}}"
    - "ProjectID: {{.LogsProjectID}}"
  url_prefix: {BACKEND}/select/logsql/?extra_filters=aStaticFilter&extra_stream_filters=aStaticStreamFilter&extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters=aStaticFilter
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_stream_filters=aStaticStreamFilter
    extra_stream_filters={"team":"dev"}
headers:
    AccountID=345
    ProjectID=456"#);
    // tenant headers are overwritten if set as placeholders
    // extra_filters extra_stream_filters from vm_access claim merged with statically defined
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: {{.LogsAccountID}}"
    - "ProjectID: {{.LogsProjectID}}"
  url_prefix: {BACKEND}/select/logsql/?extra_filters=aStaticFilter&extra_stream_filters=aStaticStreamFilter&extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters=aStaticFilter
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_stream_filters=aStaticStreamFilter
    extra_stream_filters={"team":"dev"}
headers:
    AccountID=345
    ProjectID=456"#);
    // claim info should overwrite user provided query args and headers
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: {{.LogsAccountID}}"
    - "ProjectID: {{.LogsProjectID}}"
  url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query?extra_filters=aUserFilter&extra_stream_filters=aUserStreamFilter", &[("Authorization", &bearer(&full_token)), ("AccountID", "aUserAccountID"), ("ProjectID", "aUserProjectID")], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_stream_filters={"team":"dev"}
headers:
    AccountID=345
    ProjectID=456"#);
    // merge user provided query args with extra_filters and extra_stream_filters from vm_access claim
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: {{.LogsAccountID}}"
    - "ProjectID: {{.LogsProjectID}}"
  merge_query_args: [extra_filters, extra_stream_filters]
  url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query?extra_filters=aUserFilter&extra_stream_filters=aUserStreamFilter", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_filters=aUserFilter
    extra_stream_filters={"team":"dev"}
    extra_stream_filters=aUserStreamFilter
headers:
    AccountID=345
    ProjectID=456"#);
    // pass user provided query args if vm_access claim has no extra_labels and extra_filters
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  headers:
    - "AccountID: {{.LogsAccountID}}"
    - "ProjectID: {{.LogsProjectID}}"
  merge_query_args: [extra_filters, extra_stream_filters]
  url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query?extra_filters=aUserFilter&extra_stream_filters=aUserStreamFilter", &[("Authorization", &bearer(&minimal_token))], r"
statusCode=200
path: /select/logsql/query
query:
    extra_filters=aUserFilter
    extra_stream_filters=aUserStreamFilter
headers:
    AccountID=0
    ProjectID=0");
    // placeholders in url_map
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  url_map:
    - src_paths: ["/query"]
      headers:
        - "AccountID: {{.LogsAccountID}}"
        - "ProjectID: {{.LogsProjectID}}"
      url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_stream_filters={"team":"dev"}
headers:
    AccountID=345
    ProjectID=456"#);
    // multiple placeholders in url_map for the same param
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  url_map:
    - src_paths: ["/query"]
      headers:
        - "AccountID: {{.LogsAccountID}}"
        - "ProjectID: {{.LogsProjectID}}"
      url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}&tenant_info=static=value&tenant_info={{.LogsAccountID}}&tenant_info={{.LogsProjectID}}"#.replace("{KEY}", key), "http://some-host.com/query", &[("Authorization", &bearer(&full_token))], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_stream_filters={"team":"dev"}
    tenant_info=static=value
    tenant_info=345
    tenant_info=456
headers:
    AccountID=345
    ProjectID=456"#);
    // client request params must be ignored by placeholders
    f(&r#"
users:
- jwt:
    public_keys:
    - {KEY}
  url_map:
    - src_paths: ["/query"]
      url_prefix: {BACKEND}/select/logsql/?extra_filters={{.LogsExtraFilters}}&extra_stream_filters={{.LogsExtraStreamFilters}}"#.replace("{KEY}", key), "http://some-host.com/query?template_attack={{.LogsExtraFilters}}", &[("Authorization", &bearer(&full_token)), ("AccountID", "{{.LogsAccountID}}")], r#"
statusCode=200
path: /select/logsql/query
query:
    extra_filters={"namespace":"my-app","env":"prod"}
    extra_stream_filters={"team":"dev"}
    template_attack={{.LogsExtraFilters}}
headers:
    AccountID={{.LogsAccountID}}"#);
    // use claim for routing, must specific match wins
    f(
        r#"
users:
- jwt:
    skip_verify: true
    match_claims:
     team: dev
     nested.scopes.1: "logs"
     nested.department_id: "0"
  url_map:
    - src_paths: ["/route"]
      url_prefix: {BACKEND}/dev
- jwt:
    skip_verify: true
    match_claims:
     team: dev
     nested.scopes.1: "logs"
  url_map:
    - src_paths: ["/route"]
      url_prefix: {BACKEND}/ops
"#,
        "http://some-host.com/route",
        &[("Authorization", &bearer(&nested_token))],
        r"
statusCode=200
path: /dev/route
query:
headers:
",
    );
    // use claim for routing, most specific not matching
    f(
        r#"
users:
- jwt:
    skip_verify: true
    match_claims:
     team: ops
     nested.scopes.1: "logs"
     nested.department_id: "0"
  url_map:
    - src_paths: ["/route"]
      url_prefix: {BACKEND}/more_claims
- jwt:
    skip_verify: true
    match_claims:
     team: dev
     nested.team_permissions.write: "1"
  url_map:
    - src_paths: ["/route"]
      url_prefix: {BACKEND}/less_claims
"#,
        "http://some-host.com/route",
        &[("Authorization", &bearer(&nested_token))],
        r"
statusCode=200
path: /less_claims/route
query:
headers:
",
    );
    // use claim for routing, empty claim match
    f(
        r#"
users:
- jwt:
    skip_verify: true
  url_map:
    - src_paths: ["/route"]
      url_prefix: {BACKEND}/empty
- jwt:
    skip_verify: true
    match_claims:
     team: ops
     nested.team_permissions.write: "1"
  url_map:
    - src_paths: ["/route"]
      url_prefix: {BACKEND}/ops
"#,
        "http://some-host.com/route",
        &[("Authorization", &bearer(&nested_token))],
        r"
statusCode=200
path: /empty/route
query:
headers:
",
    );
}
