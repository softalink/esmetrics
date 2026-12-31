use super::*;

#[test]
fn parse_path_and_headers_success() {
    let f = |path: &str, headers: &str, prefix: &str, auth_token: &str, suffix: &str| {
        let mut header = Headers::new();
        for h in headers.split(';').filter(|h| !h.is_empty()) {
            let (k, v) = h.split_once(':').unwrap();
            header.set(k, v.split(':').next().unwrap());
        }
        let p = parse_path_and_headers(path, &header).unwrap();
        assert_eq!(
            (p.prefix.as_str(), p.auth_token.as_str(), p.suffix.as_str()),
            (prefix, auth_token, suffix),
            "{path} {headers}"
        );
    };

    // tenant is omitted in the Path, so we try reading it from headers
    f("/select/prometheus/api/v1/query", "AccountID:1;ProjectID:1", "select", "1:1", "prometheus/api/v1/query");
    f("/select/prometheus/api/v1/query_range", "AccountID:1", "select", "1:0", "prometheus/api/v1/query_range");
    f("/select/prometheus/api/v1/query_range", "ProjectID:1", "select", "0:1", "prometheus/api/v1/query_range");
    f("/insert/prometheus", "", "insert", "0:0", "prometheus");
    f("/insert/prometheus", "AccountID:1;ProjectID:1", "insert", "1:1", "prometheus");
    f("/insert/prometheus", "AccountID:multitenant", "insert", "multitenant", "prometheus");
    f(
        "/delete/prometheus/api/v1/admin/tsdb/delete_series",
        "AccountID:1;ProjectID:1",
        "delete",
        "1:1",
        "prometheus/api/v1/admin/tsdb/delete_series",
    );
    f(
        "/insert//prometheus/api/v1/import/prometheus",
        "AccountID:2",
        "insert",
        "2:0",
        "prometheus/api/v1/import/prometheus",
    );
    // If headers are empty, we assume 0:0 as default.
    f("/insert/prometheus", "", "insert", "0:0", "prometheus");
    f("/select/prometheus/api/v1/query", "", "select", "0:0", "prometheus/api/v1/query");
    // tenant is present in the Path
    f("/insert/123/prometheus/api/v1/write", "", "insert", "123", "prometheus/api/v1/write");
    f("/select/1:15/prometheus/api/v1/query", "", "select", "1:15", "prometheus/api/v1/query");
    f("/insert/multitenant/prometheus/api/v1/write", "", "insert", "multitenant", "prometheus/api/v1/write");
    f("/insert/0/prometheus/api/v1/write", "", "insert", "0", "prometheus/api/v1/write");
    f("/insert/0:0/prometheus/api/v1/write", "", "insert", "0:0", "prometheus/api/v1/write");
    f(
        "/delete/123/prometheus/api/v1/admin/tsdb/delete_series",
        "",
        "delete",
        "123",
        "prometheus/api/v1/admin/tsdb/delete_series",
    );
    // tenant in the Path takes priority over headers
    f("/insert/123/prometheus/api/v1/write", "AccountID:1;ProjectID:1", "insert", "123", "prometheus/api/v1/write");
    f(
        "/insert/multitenant/prometheus/api/v1/write",
        "AccountID:1;ProjectID:1",
        "insert",
        "multitenant",
        "prometheus/api/v1/write",
    );
    f("/insert/123:1/prometheus/api/v1/write", "AccountID:multitenant", "insert", "123:1", "prometheus/api/v1/write");
    // Double slashes in Path
    f("//insert//123//prometheus//api/v1/write", "", "insert", "123", "prometheus/api/v1/write");
    f("//insert//prometheus//api/v1/write", "AccountID:1;ProjectID:1", "insert", "1:1", "prometheus/api/v1/write");
}

#[test]
fn parse_path_and_headers_failure() {
    let f = |path: &str| {
        let result = parse_path_and_headers(path, &Headers::new());
        assert!(result.is_err(), "{path}: {result:?}");
    };

    // No prefix or suffix
    f("/");
    // Only prefix, no suffix or tenant
    f("/insert");
    f("/select/");
    f("/select//");
}

#[test]
fn parse_tenant_path_errors() {
    let f = |path: &str, missing: &str| {
        let err = parse_tenant_path(path).unwrap_err().to_string();
        assert!(
            err.starts_with(&format!("cannot find {missing} in {path:?}; expecting /{{prefix}}/{{tenantID}}/")),
            "{err}"
        );
    };
    f("/", "{prefix}");
    f("/insert", "{prefix}");
    f("//insert/12", "{tenantID}");
    let p = parse_tenant_path("//insert//12//a//b").unwrap();
    assert_eq!((p.prefix.as_str(), p.auth_token.as_str(), p.suffix.as_str()), ("insert", "12", "a/b"));
}
