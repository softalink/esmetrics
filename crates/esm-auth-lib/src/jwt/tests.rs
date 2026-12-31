//! Ports of `lib/jwt/jwt_test.go`.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::*;

#[test]
fn parse_jwt_header_failure() {
    let f = |data: &str, expected_err: &str, encode: bool| {
        let data = if encode { URL_SAFE_NO_PAD.encode(data) } else { data.to_owned() };
        let err = Header::parse(&data).expect_err("expecting an error");
        assert_eq!(format!("{err:#}"), expected_err);
    };

    // invalid input
    f("bad input", "illegal base64 data at input byte 3", false);
    // invalid b644
    f("YmFk", r#"cannot parse JSON: cannot parse number: unexpected char: "b"; unparsed tail: "bad""#, false);
    // invalid header json
    f(
        "{]",
        r#"cannot parse JSON: cannot parse object: cannot find opening '"" for object key; unparsed tail: "]""#,
        true,
    );
    // invalid header type json
    f("[]", r#"unexpected non json object {} type: "array""#, true);
    // alg field is not a string
    f(
        r#"{"alg": 123, "typ": "JWT", "kid": "key-1"}"#,
        r#"unexpected non-string value for key="alg": value doesn't contain string; it contains number"#,
        true,
    );
    // typ field is not a string
    f(
        r#"{"alg": "RS256", "typ": 123, "kid": "key-1"}"#,
        r#"unexpected non-string value for key="typ": value doesn't contain string; it contains number"#,
        true,
    );
    // kid field is not a string
    f(
        r#"{"alg": "RS256", "typ": "JWT", "kid": 123}"#,
        r#"unexpected non-string value for key="kid": value doesn't contain string; it contains number"#,
        true,
    );
    // standard Base64 with + character (slow path in decodeB64)
    f(r#"{"alg": "RS256", "typ": "JWT/"}"#, "illegal base64 data at input byte 0", false);
    // invalid header type json
    f("[]", r#"unexpected non json object {} type: "array""#, true);
}

#[test]
fn parse_jwt_body_failure() {
    let f = |data: &str, expected_err: &str, encode: bool| {
        let data = if encode { URL_SAFE_NO_PAD.encode(data) } else { data.to_owned() };
        let err = Body::parse(&data).expect_err("expecting an error");
        assert_eq!(format!("{err:#}"), expected_err);
    };

    // invalid input
    f("bad input", "illegal base64 data at input byte 3", false);
    // invalid b644
    f("YmFk", r#"cannot parse JSON: cannot parse number: unexpected char: "b"; unparsed tail: "bad""#, false);
    // invalid body json
    f(
        "{]",
        r#"cannot parse JSON: cannot parse object: cannot find opening '"" for object key; unparsed tail: "]""#,
        true,
    );
    // non-object body type
    f("[]", r#"unexpected non json object; type: "array""#, true);
    // vm_access claim invalid type
    f(r#"{"vm_access": 123}"#, r#"unexpected type for `vm_access` field; got: "number", want object {}"#, true);
    // invalid vm_access: account_id type mismatch
    f(
        r#"{"vm_access": {"tenant_id": {"account_id": "1", "project_id": 5}}}"#,
        r#"unexpected non-int32 value for key="account_id": value doesn't contain number; it contains string"#,
        true,
    );
    // invalid vm_access: project_id type mismatch
    f(
        r#"{"vm_access": {"tenant_id": {"account_id": 1, "project_id": "5"}}}"#,
        r#"unexpected non-int32 value for key="project_id": value doesn't contain number; it contains string"#,
        true,
    );
    // invalid vm_access: extra_label type mismatch
    f(
        "\x0a{\x0a\x09\"vm_access\": {\x0a\x09\x09\"extra_labels\": [{\x0a\x09\x09\x09\"project\": \"dev\",\x0a\x09\x09\x09\"team\": \"mobile\"\x0a\x09\x09}],\x0a\x09\x09\"tenant_id\": {\x0a\x09\x09\x09\"account_id\": 1,\x0a\x09\x09\x09\"project_id\": 5\x0a\x09\x09}\x0a\x09}\x0a}",
        "cannot parse `extra_labels` field: value doesn't contain object; it contains array",
        true,
    );
    // invalid vm_access: extra_filters type mismatch
    f(
        "\x0a{\x0a\x09\"vm_access\": {\x0a\x09\x09\"extra_filters\": [{}],\x0a\x09\x09\"tenant_id\": {\x0a\x09\x09\x09\"account_id\": 1,\x0a\x09\x09\x09\"project_id\": 5\x0a\x09\x09}\x0a\x09}\x0a}",
        r#"unexpected non string array[] type for key="extra_filters": value doesn't contain string; it contains object"#,
        true,
    );
    // invalid exp claim value type
    f(
        r#"{"exp": "1610976189", "vm_access": {}}"#,
        "cannot parse `exp` field: value doesn't contain number; it contains string",
        true,
    );
    // invalid metrics metrics_account_id claim value type
    f(
        r#"{"vm_access": {"metrics_account_id": "1"}}"#,
        r#"unexpected non-uint32 value for key="metrics_account_id": value doesn't contain number; it contains string"#,
        true,
    );
    // invalid metrics metrics_project_id claim value type
    f(
        r#"{"vm_access": {"metrics_project_id": "1"}}"#,
        r#"unexpected non-uint32 value for key="metrics_project_id": value doesn't contain number; it contains string"#,
        true,
    );
    // invalid metrics metrics_extra_labels claim value type
    f(
        r#"{"vm_access": {"metrics_extra_labels": "aString"}}"#,
        r#"unexpected type for key="metrics_extra_labels", got: string, want: array string"#,
        true,
    );
    // invalid metrics metrics_extra_filters claim value type
    f(
        r#"{"vm_access": {"metrics_extra_filters": "aString"}}"#,
        r#"unexpected type for key="metrics_extra_filters", got: string, want: array string"#,
        true,
    );
    // invalid metrics logs_account_id claim value type
    f(
        r#"{"vm_access": {"logs_account_id": "1"}}"#,
        r#"unexpected non-uint32 value for key="logs_account_id": value doesn't contain number; it contains string"#,
        true,
    );
    // invalid metrics logs_project_id claim value type
    f(
        r#"{"vm_access": {"logs_project_id": "1"}}"#,
        r#"unexpected non-uint32 value for key="logs_project_id": value doesn't contain number; it contains string"#,
        true,
    );
    // invalid metrics logs_extra_filters claim value type
    f(
        r#"{"vm_access": {"logs_extra_filters": "aString"}}"#,
        r#"unexpected type for key="logs_extra_filters", got: string, want: array string"#,
        true,
    );
    // invalid metrics logs_extra_stream_filters claim value type
    f(
        r#"{"vm_access": {"logs_extra_stream_filters": "aString"}}"#,
        r#"unexpected type for key="logs_extra_stream_filters", got: string, want: array string"#,
        true,
    );
    // invalid iss claim value type
    f(
        r#"{"iss": {}, "vm_access": {}}"#,
        "cannot parse `iss` field: value doesn't contain string; it contains object",
        true,
    );
}

#[test]
fn parse_jwt_header_success() {
    // parse ok supported algorithms
    for alg in ["RS256", "RS384", "RS512", "ES256", "ES384", "ES512", "PS256", "PS384", "PS512"] {
        let data = format!(
            r#"{{
            "alg": "{alg}",
            "kid": "test"
        }}"#
        );
        let header = Header::parse(&URL_SAFE_NO_PAD.encode(data)).unwrap();
        assert_eq!(header, Header { alg: alg.to_owned(), typ: String::new(), kid: "test".to_owned() });
    }
}

/// The checked fields of a [`Body`].
#[derive(Default)]
struct Expected {
    exp: i64,
    iat: i64,
    iss: String,
    jti: String,
    scope: String,
    vm_access: VmAccessClaim,
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parse_jwt_body_success() {
    let f = |data: &str, expected: Expected| {
        let result = Body::parse(&URL_SAFE_NO_PAD.encode(data)).unwrap();
        assert_eq!(result.exp, expected.exp);
        assert_eq!(result.iat, expected.iat);
        assert_eq!(result.iss, expected.iss);
        assert_eq!(result.scope, expected.scope);
        assert_eq!(result.jti, expected.jti);
        // Go compares only the deprecated fields.
        assert_eq!(result.vm_access, expected.vm_access);
    };

    f(r#"{"vm_access": {}}"#, Expected { vm_access: VmAccessClaim::default(), ..Default::default() });
    f(r#"{"vm_access": {"tenant_id": {}}}"#, Expected { vm_access: VmAccessClaim::default(), ..Default::default() });
    f(
        r#"{"iss": "theIssuer", "vm_access": {"tenant_id": {}}}"#,
        Expected { iss: "theIssuer".to_owned(), vm_access: VmAccessClaim::default(), ..Default::default() },
    );

    f(
        r#"
{
    "vm_access": {
        "tenant_id": {
            "project_id": 5,
            "account_id": 1
        }
    }
}"#,
        Expected {
            vm_access: VmAccessClaim { tenant: TenantId { project_id: 5, account_id: 1 }, ..Default::default() },
            ..Default::default()
        },
    );

    f(
        r#"
{
    "vm_access": {
        "extra_labels": {
            "project": "dev",
            "team": "mobile"
        }
    }
}"#,
        Expected {
            vm_access: VmAccessClaim { labels: strings(&["project=dev", "team=mobile"]), ..Default::default() },
            ..Default::default()
        },
    );

    f(
        r#"
{
    "vm_access": {
        "extra_filters": [
             "{project=\"dev\"}",
             "{team=~\"mobile\"}"
         ]
    }
}"#,
        Expected {
            vm_access: VmAccessClaim {
                extra_filters: strings(&[r#"{project="dev"}"#, r#"{team=~"mobile"}"#]),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    f(
        r#"
{
    "vm_access": {
        "tenant_id": {
            "project_id": 5,
            "account_id": 1
        },
        "extra_labels": {
            "project": "dev",
            "team": "mobile"
        },
        "extra_filters": [
             "{project=\"dev\"}",
             "{team=~\"mobile\"}"
         ]
    }
}"#,
        Expected {
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 5, account_id: 1 },
                labels: strings(&["project=dev", "team=mobile"]),
                extra_filters: strings(&[r#"{project="dev"}"#, r#"{team=~"mobile"}"#]),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    f(
        r#"
{
    "exp": 1610976189,
    "iat": 1610975889,
    "jti": "9b194187-6bb7-4244-9d1b-559eab2ef7f3",
    "scope": "openid email profile",
    "vm_access": {}
}"#,
        Expected {
            exp: 1610976189,
            iat: 1610975889,
            jti: "9b194187-6bb7-4244-9d1b-559eab2ef7f3".to_owned(),
            scope: "openid email profile".to_owned(),
            ..Default::default()
        },
    );
    // scope as []string
    f(
        r#"
{
    "exp": 1610976189,
    "iat": 1610975889,
    "jti": "9b194187-6bb7-4244-9d1b-559eab2ef7f3",
    "scope": ["openid","email","profile"],
    "vm_access": {}
}"#,
        Expected {
            exp: 1610976189,
            iat: 1610975889,
            jti: "9b194187-6bb7-4244-9d1b-559eab2ef7f3".to_owned(),
            scope: "openid email profile".to_owned(),
            ..Default::default()
        },
    );

    // metrics vm_access claim
    f(
        r#"
{
    "vm_access": {
        "metrics_account_id": 1,
        "metrics_project_id": 5,
        "metrics_extra_labels": [
            "project=dev",
            "team=mobile"
        ],
        "metrics_extra_filters": [
            "{project=\"dev\"}"
        ]
    }
}"#,
        Expected {
            vm_access: VmAccessClaim {
                metrics_account_id: 1,
                metrics_project_id: 5,
                metrics_extra_labels: strings(&["project=dev", "team=mobile"]),
                metrics_extra_filters: strings(&[r#"{project="dev"}"#]),
                ..Default::default()
            },
            ..Default::default()
        },
    );

    // logs vm_access claim
    f(
        r#"
{
    "vm_access": {
        "logs_account_id": 1,
        "logs_project_id": 5,
        "logs_extra_filters": [
            "{\"namespace\":\"my-app\",\"env\":\"prod\"}"
        ],
        "logs_extra_stream_filters": [
            "{project=\"dev\"}"
        ]
    }
}"#,
        Expected {
            vm_access: VmAccessClaim {
                logs_account_id: 1,
                logs_project_id: 5,
                logs_extra_filters: strings(&[r#"{"namespace":"my-app","env":"prod"}"#]),
                logs_extra_stream_filters: strings(&[r#"{project="dev"}"#]),
                ..Default::default()
            },
            ..Default::default()
        },
    );
}

#[test]
fn parse_jwt_body_vm_access_presence() {
    let f = |data: &str, want: bool| {
        assert_eq!(Body::parse(&URL_SAFE_NO_PAD.encode(data)).unwrap().has_vm_access, want, "{data}");
    };

    // vm_access claim is present
    f(r#"{"vm_access": {}}"#, true);
    f(r#"{"vm_access": {"metrics_account_id": 1}}"#, true);
    // vm_access claim is absent or null - parsing must succeed with hasVMAccess=false
    f("{}", false);
    f(r#"{"vm_access": null}"#, false);
    f(r#"{"role": "admin"}"#, false);
}

#[test]
fn new_token_from_request_failure() {
    let f = |headers: &Headers| {
        Token::from_headers(headers, "Authorization", false).expect_err("expecting an error");
    };

    // missing header
    f(&Headers::new());

    // bad input
    f(&authorization("Bearer fsfFSF"));

    // bad input malformed
    f(&authorization(
        "Bearer eyJhbGciOiJSUzI1NiIsInR5cCIgOiAiSldUIiwia2lkIiA6ICJhQVpvQ0d2dUdiRm9mdFdIeFFaeVJTUWVuM3lYNFUwR1BsUDVvWk9RU3djIn0.eyJleHAiOjE2MTA4ODkyNjYsImlhdCI6MTYxMDg4ODk2NiwiYXV0aF90aW1lIjoxNjEwODg4MDQ0LCJqdGkiOiIwOWEwNThhMi0wNzUyLTRlY2QtYTRlOS1iNjVlODVhZjQyM2YiLCJpc3MiOiJodHRwczovL2xvY2FsaG9zdDo4NDQzL2F1dGgvcmVhbG1zL3Rlc3QiLCJhdWQiOiJhY2NvdW50Iiwic3ViIjoiNDYwODU5NDEtYjkyYi00NzFhLWIwNWEtOTU5OWNhMjlkYTFlIiwidHlwIjoiQmVhcmVyIiwiYXpwIjoiZ3JhZmFuYSIsInNlc3Npb25fc3RhdGUiOiIzZGRjODc0OS1lZTI2LTQ2ODEtOWNlYy03M2U5YmIyZmRkOGUiLCJhY3IiOiIwIiwiYWxsb3dlZC1vcmlnaW5zIjpbImh0dHA6Ly9sb2NhbGhvc3Q6MzAwMCJdLCJyZWFsbV9hY2Nlc3MiOnsicm9sZXMiOlsib2ZmbGluZV9hY2Nlc3MiLCJ1bWFfYXV0aG9yaXphdGlvbiJdfSwicmVzb3VyY2VfYWNjZXNzIjp7ImFjY291bnQiOnsicm9sZXMiOlsibWFuYWdlLWFjY291bnQiLCJtYW5hZ2UtYWNjb3VudC1saW5rcyIsInZpZXctcHJvZmlsZSJdfX0sInNjb3BlIjoib3BlbmlkIGVtYWlsIHByb2ZpbGUiLCJ2bS1hY2Nlc3MiOnsibGFiZWxzIjp7InByb2plY3QiOiJkZXYiLCJ0ZWFtIjoibW9iaWxlIn0sInRlbmFudElEIjp7ImFjY291bnRJRCI6MSwicHJvamVjdElEIjo1fX0sImVtYWlsX3ZlcmlmaWVkIjpmYWxzZSwibmFtZSI6InRnIHRnIiwicHJvamVjdCI6Im1vYmlsZSIsInByZWZlcnJlZF91c2VybmFtZSI6InRnIiwidGVhbSI6ImRldiIsImdpdmVuX25hbWUiOiJ0ZyIsImZhbWlseV9uYW1lIjoidGciLCJlbWFpbCI6InRnQGZnaHQubmV0In0",
    ));
}

fn authorization(value: &str) -> Headers {
    let mut headers = Headers::new();
    headers.add("Authorization", value);
    headers
}

struct ExpectedToken {
    body: Expected,
    header: Header,
}

#[test]
fn new_token_from_request_success() {
    let f = |headers: &Headers, expected: &ExpectedToken, enforce_prefix: bool| {
        let result = Token::from_headers(headers, "Authorization", enforce_prefix).unwrap();
        assert_eq!(result.body.iat, expected.body.iat);
        assert_eq!(result.body.exp, expected.body.exp);
        assert_eq!(result.body.vm_access, expected.body.vm_access);
        assert_eq!(result.header, expected.header);
    };

    // parse ok
    let r = authorization(
        "Bearer eyJhbGciOiJSUzI1NiIsInR5cCIgOiAiSldUIiwia2lkIiA6ICJhQVpvQ0d2dUdiRm9mdFdIeFFaeVJTUWVuM3lYNFUwR1BsUDVvWk9RU3djIn0.eyJleHAiOjE2MTA5NzYxODksImlhdCI6MTYxMDk3NTg4OSwiYXV0aF90aW1lIjoxNjEwOTc1ODg5LCJqdGkiOiI5YjE5NDE4Ny02YmI3LTQyNDQtOWQxYi01NTllYWIyZWY3ZjMiLCJpc3MiOiJodHRwczovL2xvY2FsaG9zdDo4NDQzL2F1dGgvcmVhbG1zL3Rlc3QiLCJhdWQiOiJhY2NvdW50Iiwic3ViIjoiNDYwODU5NDEtYjkyYi00NzFhLWIwNWEtOTU5OWNhMjlkYTFlIiwidHlwIjoiQmVhcmVyIiwiYXpwIjoiZ3JhZmFuYSIsInNlc3Npb25fc3RhdGUiOiIxMzc3ZDEwMi03NTJiLTQ0ODYtOTlkYS1jMjA4MjRiODJkMzEiLCJhY3IiOiIxIiwiYWxsb3dlZC1vcmlnaW5zIjpbImh0dHA6Ly9sb2NhbGhvc3Q6MzAwMCJdLCJyZWFsbV9hY2Nlc3MiOnsicm9sZXMiOlsib2ZmbGluZV9hY2Nlc3MiLCJ1bWFfYXV0aG9yaXphdGlvbiJdfSwicmVzb3VyY2VfYWNjZXNzIjp7ImFjY291bnQiOnsicm9sZXMiOlsibWFuYWdlLWFjY291bnQiLCJtYW5hZ2UtYWNjb3VudC1saW5rcyIsInZpZXctcHJvZmlsZSJdfX0sInNjb3BlIjoib3BlbmlkIGVtYWlsIHByb2ZpbGUiLCJ2bV9hY2Nlc3MiOnsiZXh0cmFfbGFiZWxzIjp7InByb2plY3QiOiJkZXYiLCJ0ZWFtIjoibW9iaWxlIn0sInRlbmFudF9pZCI6eyJhY2NvdW50X2lkIjoxLCJwcm9qZWN0X2lkIjo1fX0sImVtYWlsX3ZlcmlmaWVkIjpmYWxzZSwibmFtZSI6InRnIHRnIiwicHJvamVjdCI6Im1vYmlsZSIsInByZWZlcnJlZF91c2VybmFtZSI6InRnIiwidGVhbSI6ImRldiIsImdpdmVuX25hbWUiOiJ0ZyIsImZhbWlseV9uYW1lIjoidGciLCJlbWFpbCI6InRnQGZnaHQubmV0In0.XErPkz-qL-EV8BBAR17MoFytc5ajYRz71f9_GOuG1AVcMnUsD6D3x4z5jL1dLyoGGm8OUW_RIVrjMpZf_xOfgQKRVHAMaJi64UtpwS8EF50mlOCDAdKl6wlzAS4laV3dW9W9QrTH7TMetG33WVsJGaD-MIwSYJ5peh6u__oniezsRavw8Qw3nLpZCQPb-NatT3Q1raj1ymLJErJPtUBSk3ieWCVpTMo4ZYKFIQt2wjHeOVOF_3suhPfhgEgXlN6aUq3xeYJ1aAtl_5Ao3pB2pto46kDSXIulQQuGdttsw7bSDOYqZ-tx3y7DBWNdIcghsO_iMvrA805j5hG4Nu84Sw",
    );
    let expected = ExpectedToken {
        body: Expected {
            exp: 1610976189,
            iat: 1610975889,
            jti: "09a058a2-0752-4ecd-a4e9-b65e85af423f".to_owned(),
            scope: "openid email profile".to_owned(),
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 5, account_id: 1 },
                labels: strings(&["project=dev", "team=mobile"]),
                ..Default::default()
            },
            ..Default::default()
        },
        header: Header {
            alg: "RS256".to_owned(),
            kid: "aAZoCGvuGbFoftWHxQZyRSQen3yX4U0GPlP5oZOQSwc".to_owned(),
            typ: "JWT".to_owned(),
        },
    };
    f(&r, &expected, true);

    // parse ok with non-standard "BEARER" prefix
    let r = authorization(
        "BEARER eyJhbGciOiJSUzI1NiIsInR5cCIgOiAiSldUIiwia2lkIiA6ICJhQVpvQ0d2dUdiRm9mdFdIeFFaeVJTUWVuM3lYNFUwR1BsUDVvWk9RU3djIn0.eyJleHAiOjE2MTA5NzYxODksImlhdCI6MTYxMDk3NTg4OSwiYXV0aF90aW1lIjoxNjEwOTc1ODg5LCJqdGkiOiI5YjE5NDE4Ny02YmI3LTQyNDQtOWQxYi01NTllYWIyZWY3ZjMiLCJpc3MiOiJodHRwczovL2xvY2FsaG9zdDo4NDQzL2F1dGgvcmVhbG1zL3Rlc3QiLCJhdWQiOiJhY2NvdW50Iiwic3ViIjoiNDYwODU5NDEtYjkyYi00NzFhLWIwNWEtOTU5OWNhMjlkYTFlIiwidHlwIjoiQmVhcmVyIiwiYXpwIjoiZ3JhZmFuYSIsInNlc3Npb25fc3RhdGUiOiIxMzc3ZDEwMi03NTJiLTQ0ODYtOTlkYS1jMjA4MjRiODJkMzEiLCJhY3IiOiIxIiwiYWxsb3dlZC1vcmlnaW5zIjpbImh0dHA6Ly9sb2NhbGhvc3Q6MzAwMCJdLCJyZWFsbV9hY2Nlc3MiOnsicm9sZXMiOlsib2ZmbGluZV9hY2Nlc3MiLCJ1bWFfYXV0aG9yaXphdGlvbiJdfSwicmVzb3VyY2VfYWNjZXNzIjp7ImFjY291bnQiOnsicm9sZXMiOlsibWFuYWdlLWFjY291bnQiLCJtYW5hZ2UtYWNjb3VudC1saW5rcyIsInZpZXctcHJvZmlsZSJdfX0sInNjb3BlIjoib3BlbmlkIGVtYWlsIHByb2ZpbGUiLCJ2bV9hY2Nlc3MiOnsiZXh0cmFfbGFiZWxzIjp7InByb2plY3QiOiJkZXYiLCJ0ZWFtIjoibW9iaWxlIn0sInRlbmFudF9pZCI6eyJhY2NvdW50X2lkIjoxLCJwcm9qZWN0X2lkIjo1fX0sImVtYWlsX3ZlcmlmaWVkIjpmYWxzZSwibmFtZSI6InRnIHRnIiwicHJvamVjdCI6Im1vYmlsZSIsInByZWZlcnJlZF91c2VybmFtZSI6InRnIiwidGVhbSI6ImRldiIsImdpdmVuX25hbWUiOiJ0ZyIsImZhbWlseV9uYW1lIjoidGciLCJlbWFpbCI6InRnQGZnaHQubmV0In0.XErPkz-qL-EV8BBAR17MoFytc5ajYRz71f9_GOuG1AVcMnUsD6D3x4z5jL1dLyoGGm8OUW_RIVrjMpZf_xOfgQKRVHAMaJi64UtpwS8EF50mlOCDAdKl6wlzAS4laV3dW9W9QrTH7TMetG33WVsJGaD-MIwSYJ5peh6u__oniezsRavw8Qw3nLpZCQPb-NatT3Q1raj1ymLJErJPtUBSk3ieWCVpTMo4ZYKFIQt2wjHeOVOF_3suhPfhgEgXlN6aUq3xeYJ1aAtl_5Ao3pB2pto46kDSXIulQQuGdttsw7bSDOYqZ-tx3y7DBWNdIcghsO_iMvrA805j5hG4Nu84Sw",
    );
    let expected = ExpectedToken {
        body: Expected {
            exp: 1610976189,
            iat: 1610975889,
            jti: "09a058a2-0752-4ecd-a4e9-b65e85af423f".to_owned(),
            scope: "openid email profile".to_owned(),
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 5, account_id: 1 },
                labels: strings(&["project=dev", "team=mobile"]),
                ..Default::default()
            },
            ..Default::default()
        },
        header: Header {
            alg: "RS256".to_owned(),
            kid: "aAZoCGvuGbFoftWHxQZyRSQen3yX4U0GPlP5oZOQSwc".to_owned(),
            typ: "JWT".to_owned(),
        },
    };
    f(&r, &expected, true);

    // go-jwt
    let r = authorization(
        "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJleHAiOjE2NDU1MzY3NTgsImlhdCI6MTY0NTUzNjYzOCwidm1fYWNjZXNzIjp7ImV4dHJhX2ZpbHRlcnMiOlsie25hbWVzcGFjZT1-XCJlaWZ0ZGkxLXRlc3RcIn0iXSwibW9kZSI6MSwidGVuYW50X2lkIjp7ImFjY291bnRfaWQiOjEsInByb2plY3RfaWQiOjB9fX0.4r3zE487ochfj_GgYRpbjmid5ktlBH0bKfz3Ut45Foc",
    );
    let expected = ExpectedToken {
        body: Expected {
            iat: 1645536638,
            exp: 1645536758,
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 0, account_id: 1 },
                extra_filters: strings(&[r#"{namespace=~"eiftdi1-test"}"#]),
                mode: 1,
                ..Default::default()
            },
            ..Default::default()
        },
        header: Header { alg: "HS256".to_owned(), typ: "JWT".to_owned(), kid: String::new() },
    };
    f(&r, &expected, true);

    // jwt-with-std-b64
    let r = authorization(
        "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJleHAiOjE2NDU2MDY5OTgsImlhdCI6MTY0NTYwNjg3OCwidm1fYWNjZXNzIjp7ImV4dHJhX2ZpbHRlcnMiOlsie25hbWVzcGFjZT1+XCJlaWZ0ZGkxLXRlc3RcIn0iXSwibW9kZSI6MSwidGVuYW50X2lkIjp7ImFjY291bnRfaWQiOjEsInByb2plY3RfaWQiOjB9fX0.oAYJdff8DK4+P1oR6tBE1l2mq79p3eJ5crXlkO+CxcA",
    );
    let expected = ExpectedToken {
        body: Expected {
            iat: 1645606878,
            exp: 1645606998,
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 0, account_id: 1 },
                extra_filters: strings(&[r#"{namespace=~"eiftdi1-test"}"#]),
                mode: 1,
                ..Default::default()
            },
            ..Default::default()
        },
        header: Header { alg: "HS256".to_owned(), typ: "JWT".to_owned(), kid: String::new() },
    };
    f(&r, &expected, true);

    // parse ok with filters
    let r = authorization(
        "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6ImFBWm9DR3Z1R2JGb2Z0V0h4UVp5UlNRZW4zeVg0VTBHUGxQNW9aT1FTd2MifQ.eyJleHAiOjE2MTA5NzYxODksImlhdCI6MTYxMDk3NTg4OSwiYXV0aF90aW1lIjoxNjEwOTc1ODg5LCJqdGkiOiI5YjE5NDE4Ny02YmI3LTQyNDQtOWQxYi01NTllYWIyZWY3ZjMiLCJpc3MiOiJodHRwczovL2xvY2FsaG9zdDo4NDQzL2F1dGgvcmVhbG1zL3Rlc3QiLCJhdWQiOiJhY2NvdW50Iiwic3ViIjoiNDYwODU5NDEtYjkyYi00NzFhLWIwNWEtOTU5OWNhMjlkYTFlIiwidHlwIjoiQmVhcmVyIiwiYXpwIjoiZ3JhZmFuYSIsInNlc3Npb25fc3RhdGUiOiIxMzc3ZDEwMi03NTJiLTQ0ODYtOTlkYS1jMjA4MjRiODJkMzEiLCJhY3IiOiIxIiwiYWxsb3dlZC1vcmlnaW5zIjpbImh0dHA6Ly9sb2NhbGhvc3Q6MzAwMCJdLCJyZWFsbV9hY2Nlc3MiOnsicm9sZXMiOlsib2ZmbGluZV9hY2Nlc3MiLCJ1bWFfYXV0aG9yaXphdGlvbiJdfSwicmVzb3VyY2VfYWNjZXNzIjp7ImFjY291bnQiOnsicm9sZXMiOlsibWFuYWdlLWFjY291bnQiLCJtYW5hZ2UtYWNjb3VudC1saW5rcyIsInZpZXctcHJvZmlsZSJdfX0sInNjb3BlIjoib3BlbmlkIGVtYWlsIHByb2ZpbGUiLCJ2bV9hY2Nlc3MiOnsiZXh0cmFfbGFiZWxzIjp7InByb2plY3QiOiJkZXYiLCJ0ZWFtIjoibW9iaWxlIn0sImV4dHJhX2ZpbHRlcnMiOlsie2Vudj1+XCJwcm9kfGRldlwifSIsInt0ZWFtIT1cInRlc3RcIn0iXSwidGVuYW50X2lkIjp7ImFjY291bnRfaWQiOjEsInByb2plY3RfaWQiOjV9fSwiZW1haWxfdmVyaWZpZWQiOmZhbHNlLCJuYW1lIjoidGcgdGciLCJwcm9qZWN0IjoibW9iaWxlIiwicHJlZmVycmVkX3VzZXJuYW1lIjoidGciLCJ0ZWFtIjoiZGV2IiwiZ2l2ZW5fbmFtZSI6InRnIiwiZmFtaWx5X25hbWUiOiJ0ZyJ9.Nx9An-sqto8ClmNah8Mi6y16mjB6jk-I1kxQdtP0j0c",
    );
    let expected = ExpectedToken {
        body: Expected {
            exp: 1610976189,
            iat: 1610975889,
            jti: "09a058a2-0752-4ecd-a4e9-b65e85af423f".to_owned(),
            scope: "openid email profile".to_owned(),
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 5, account_id: 1 },
                labels: strings(&["project=dev", "team=mobile"]),
                extra_filters: strings(&[r#"{env=~"prod|dev"}"#, r#"{team!="test"}"#]),
                ..Default::default()
            },
            ..Default::default()
        },
        header: Header {
            alg: "HS256".to_owned(),
            kid: "aAZoCGvuGbFoftWHxQZyRSQen3yX4U0GPlP5oZOQSwc".to_owned(),
            typ: "JWT".to_owned(),
        },
    };
    f(&r, &expected, true);

    // parse ok without prefix
    let r = authorization(
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6ImFBWm9DR3Z1R2JGb2Z0V0h4UVp5UlNRZW4zeVg0VTBHUGxQNW9aT1FTd2MifQ.eyJleHAiOjE2MTA5NzYxODksImlhdCI6MTYxMDk3NTg4OSwiYXV0aF90aW1lIjoxNjEwOTc1ODg5LCJqdGkiOiI5YjE5NDE4Ny02YmI3LTQyNDQtOWQxYi01NTllYWIyZWY3ZjMiLCJpc3MiOiJodHRwczovL2xvY2FsaG9zdDo4NDQzL2F1dGgvcmVhbG1zL3Rlc3QiLCJhdWQiOiJhY2NvdW50Iiwic3ViIjoiNDYwODU5NDEtYjkyYi00NzFhLWIwNWEtOTU5OWNhMjlkYTFlIiwidHlwIjoiQmVhcmVyIiwiYXpwIjoiZ3JhZmFuYSIsInNlc3Npb25fc3RhdGUiOiIxMzc3ZDEwMi03NTJiLTQ0ODYtOTlkYS1jMjA4MjRiODJkMzEiLCJhY3IiOiIxIiwiYWxsb3dlZC1vcmlnaW5zIjpbImh0dHA6Ly9sb2NhbGhvc3Q6MzAwMCJdLCJyZWFsbV9hY2Nlc3MiOnsicm9sZXMiOlsib2ZmbGluZV9hY2Nlc3MiLCJ1bWFfYXV0aG9yaXphdGlvbiJdfSwicmVzb3VyY2VfYWNjZXNzIjp7ImFjY291bnQiOnsicm9sZXMiOlsibWFuYWdlLWFjY291bnQiLCJtYW5hZ2UtYWNjb3VudC1saW5rcyIsInZpZXctcHJvZmlsZSJdfX0sInNjb3BlIjoib3BlbmlkIGVtYWlsIHByb2ZpbGUiLCJ2bV9hY2Nlc3MiOnsiZXh0cmFfbGFiZWxzIjp7InByb2plY3QiOiJkZXYiLCJ0ZWFtIjoibW9iaWxlIn0sImV4dHJhX2ZpbHRlcnMiOlsie2Vudj1+XCJwcm9kfGRldlwifSIsInt0ZWFtIT1cInRlc3RcIn0iXSwidGVuYW50X2lkIjp7ImFjY291bnRfaWQiOjEsInByb2plY3RfaWQiOjV9fSwiZW1haWxfdmVyaWZpZWQiOmZhbHNlLCJuYW1lIjoidGcgdGciLCJwcm9qZWN0IjoibW9iaWxlIiwicHJlZmVycmVkX3VzZXJuYW1lIjoidGciLCJ0ZWFtIjoiZGV2IiwiZ2l2ZW5fbmFtZSI6InRnIiwiZmFtaWx5X25hbWUiOiJ0ZyJ9.Nx9An-sqto8ClmNah8Mi6y16mjB6jk-I1kxQdtP0j0c",
    );
    let expected = ExpectedToken {
        body: Expected {
            exp: 1610976189,
            iat: 1610975889,
            jti: "09a058a2-0752-4ecd-a4e9-b65e85af423f".to_owned(),
            scope: "openid email profile".to_owned(),
            vm_access: VmAccessClaim {
                tenant: TenantId { project_id: 5, account_id: 1 },
                labels: strings(&["project=dev", "team=mobile"]),
                extra_filters: strings(&[r#"{env=~"prod|dev"}"#, r#"{team!="test"}"#]),
                ..Default::default()
            },
            ..Default::default()
        },
        header: Header {
            alg: "HS256".to_owned(),
            kid: "aAZoCGvuGbFoftWHxQZyRSQen3yX4U0GPlP5oZOQSwc".to_owned(),
            typ: "JWT".to_owned(),
        },
    };
    f(&r, &expected, false);

    // parse ok with string vm_access
    let r = authorization(
        "eyJ0eXAiOiJKV1QiLCJhbGciOiJSUzI1NiIsImtpZCI6Ikg5bmo1QU9Tc3dNcGhnMVNGeDdqYVYtbEI5dyJ9.eyJhdWQiOiJleGFtcGxlLWNsaWVudCIsImlzcyI6Imh0dHBzOi8vYXV0aC5leGFtcGxlLmNvbS92Mi4wIiwiaWF0IjoxNzI1NjI1MzMyLCJuYmYiOjE3MjU2MjUzMzIsImV4cCI6MTcyNTYyOTIzMiwibmFtZSI6IlRlc3QgVXNlciIsInByZWZlcnJlZF91c2VybmFtZSI6InRlc3QtdXNlckBleGFtcGxlLmNvbSIsInN1YiI6InRlc3QtdXNlciIsInZlciI6IjIuMCIsInZtX2FjY2VzcyI6IntcInRlbmFudF9pZFwiOntcInByb2plY3RfaWRcIjogNSwgXCJhY2NvdW50X2lkXCI6IDF9fSJ9.bWFkZS11cCBzaWduYXR1cmUsIHRoaXMgdG9rZW4gd2FzIG5ldmVyIGlzc3VlZCBieSBhbnlvbmU",
    );

    let expected = ExpectedToken {
        body: Expected {
            exp: 1725629232,
            iat: 1725625332,
            vm_access: VmAccessClaim { tenant: TenantId { project_id: 5, account_id: 1 }, ..Default::default() },
            ..Default::default()
        },
        header: Header {
            alg: "RS256".to_owned(),
            kid: "H9nj5AOSswMphg1SFx7jaV-lB9w".to_owned(),
            typ: "JWT".to_owned(),
        },
    };
    f(&r, &expected, false);

    // parse ok with scope being slice of strings
    let r = authorization(
        "Bearer ewogICJ0eXAiOiJKV1QiLAogICJhbGciOiJSUzI1NiIsCiAgImtpZCI6Ikg5bmo1QU9Tc3dNcGhnMVNGeDdqYVYtbEI5dyIKfQ.ewogICJhdWQiOiAiZXhhbXBsZS1jbGllbnQiLAogICJpc3MiOiAiaHR0cHM6Ly9hdXRoLmV4YW1wbGUuY29tL3YyLjAiLAogICJpYXQiOiAxNzI1NjI1MzMyLAogICJuYmYiOiAxNzI1NjI1MzMyLAogICJleHAiOiAxNzI1NjI5MjMyLAogICJuYW1lIjogIlRlc3QgVXNlciIsCiAgInByZWZlcnJlZF91c2VybmFtZSI6ICJ0ZXN0LXVzZXJAZXhhbXBsZS5jb20iLAogICJzdWIiOiAidGVzdC11c2VyIiwKICAidmVyIjogIjIuMCIsCiAgInZtX2FjY2VzcyI6ICJ7XCJ0ZW5hbnRfaWRcIjp7XCJwcm9qZWN0X2lkXCI6IDUsIFwiYWNjb3VudF9pZFwiOiAxfX0iLAogICJzY29wZSI6IFsKICAgICJvcGVuaWQiLAogICAgInZtIgogIF0KfQ.bWFkZS11cCBzaWduYXR1cmUsIHRoaXMgdG9rZW4gd2FzIG5ldmVyIGlzc3VlZCBieSBhbnlvbmU",
    );

    let expected = ExpectedToken {
        body: Expected {
            exp: 1725629232,
            iat: 1725625332,
            vm_access: VmAccessClaim { tenant: TenantId { project_id: 5, account_id: 1 }, ..Default::default() },
            ..Default::default()
        },
        header: Header {
            alg: "RS256".to_owned(),
            kid: "H9nj5AOSswMphg1SFx7jaV-lB9w".to_owned(),
            typ: "JWT".to_owned(),
        },
    };
    f(&r, &expected, false);
}

#[test]
fn token_match_claims() {
    // {
    //   "iss": "https://login.microsoftonline.com/-6691-4868-a77b-1b0f9bbe5f43/v2.0",
    //   "iat": 1725625332,
    //   "exp": 1725629232,
    //   "name": "Zakhar",
    //   "key.with.dot": "issuer",
    //   "security": {
    //     "permissions": [
    //       {"read": true},
    //       {"write": true}
    //     ],
    //     "nested_array": [
    //       {"values":["read","write"]}
    //     ],
    //     "audit":{
    //       "scope": "",
    //       "score": 1.05,
    //       "user_id": 100
    //     }
    //   },
    //   "ver": 2.0,
    //   "vm_access": "{\"tenant_id\":{\"project_id\": 5, \"account_id\": 1}}",
    //   "scope": "[\"openid\",\"vm\"]"
    // }
    let with_str_fields = Token::parse("eyJ0eXAiOiJKV1QiLCJhbGciOiJSUzI1NiIsImtpZCI6ImZmZi1sQjl3In0.eyJpc3MiOiJodHRwczovL2xvZ2luLm1pY3Jvc29mdG9ubGluZS5jb20vLTY2OTEtNDg2OC1hNzdiLTFiMGY5YmJlNWY0My92Mi4wIiwiaWF0IjoxNzI1NjI1MzMyLCJleHAiOjE3MjU2MjkyMzIsIm5hbWUiOiJaYWtoYXIiLCJrZXkud2l0aC5kb3QiOiJpc3N1ZXIiLCJzZWN1cml0eSI6eyJwZXJtaXNzaW9ucyI6W3sicmVhZCI6dHJ1ZX0seyJ3cml0ZSI6dHJ1ZX1dLCJuZXN0ZWRfYXJyYXkiOlt7InZhbHVlcyI6WyJyZWFkIiwid3JpdGUiXX1dLCJhdWRpdCI6eyJzY29wZSI6IiIsInNjb3JlIjoxLjA1LCJ1c2VyX2lkIjoxMDB9fSwidmVyIjoyLCJ2bV9hY2Nlc3MiOiJ7XCJ0ZW5hbnRfaWRcIjp7XCJwcm9qZWN0X2lkXCI6IDUsIFwiYWNjb3VudF9pZFwiOiAxfX0iLCJzY29wZSI6WyJvcGVuaWQiLCJ2bSJdfQ.Xczc0_QUCtQtZli2cLKjraKSelCGOZaBemttVb65ekBPL1lkK813KwlGmD_LLvBTkHOumMEjFr2P8TcQeixhDC4oZ2D3yxwdsOEpnSfuWs0hw0Edqzd7D1E2DFD2ptB6X8-qAizQM_tDAhRn6U_H886EXu_ebaiGcf7k7akqv1LY6SZhGLjYKcI3HERQtqor7ZROGbckE1Swak5YoZBdBp-WI-h7CSFsWrK9E3Dcl7Sn42PzgyR5TaxQ7n4VIIUXa0VTUukL-v_g-qzBrgyrujUhtS4hnZIBBQ1qSESjWyceGW7SRtwOWCGQG8kBwUvlWgbwrz5_pp_A6trwtag2rA", false).unwrap();
    // {
    //   "iss": "https://login.microsoftonline.com/-6691-4868-a77b-1b0f9bbe5f43/v2.0",
    //   "iat": 1725625332,
    //   "exp": 1725629232,
    //   "name": "Zakhar",
    //   "dict.with_dot": {
    //     "key": "value"
    //   },
    //   "ver": 2.0,
    //   "vm_access": {
    //     "tenant_id":
    //      {
    //        "project_id": 5,
    //        "account_id": 1
    //      },
    //     "extra_labels": {
    //       "key": "value"
    //     }
    //   },
    //   "scope": "openid vm"
    // }
    let with_object_fields = Token::parse("eyJ0eXAiOiJKV1QiLCJhbGciOiJSUzI1NiIsImtpZCI6ImZmZi1sQjl3In0.eyJpc3MiOiJodHRwczovL2xvZ2luLm1pY3Jvc29mdG9ubGluZS5jb20vLTY2OTEtNDg2OC1hNzdiLTFiMGY5YmJlNWY0My92Mi4wIiwiaWF0IjoxNzI1NjI1MzMyLCJleHAiOjE3MjU2MjkyMzIsIm5hbWUiOiJaYWtoYXIiLCJkaWN0LndpdGhfZG90Ijp7ImtleSI6InZhbHVlIn0sInZlciI6Miwidm1fYWNjZXNzIjp7InRlbmFudF9pZCI6eyJwcm9qZWN0X2lkIjo1LCJhY2NvdW50X2lkIjoxfSwiZXh0cmFfbGFiZWxzIjp7ImtleSI6InZhbHVlIn19LCJzY29wZSI6Im9wZW5pZCB2bSJ9.CpSZbF0uzhg1vEYmMaZGAvVW2GIKTJ_BvFN6Ihfg0uQoeXYv3g8PENH3jfDAMI1m3tCoTdfY-HTrB4Nj85TlBvcpPlOYxOggW-yPK_3F8yNsP4WlIJh-FYJNM3c4eanzj37mhVRoA_v1rpDfWij2nGLR2TKo3C6CXNjOJATnuVllncJaXPHgGazP5yEFsbIeQdE1Yf8VxLNGcFAMrXADIL9Gh8kNvqp6AxHiYC5bU8AmkMHsO0YwomMFLwgB_QfJ_9O3CebVMirOMoJFRt01Mx7NbUWzciWXWtlShj_ADBL-lEpqUre2Ma6iayrXcvlYuVQYZZw8MkVEkKfq3TQA6Q", false).unwrap();
    // {
    //   "name": "Test",
    //   "roles": ["read", "write", "admin"],
    //   "group_ids": [100, 200, 300],
    //   "mixed": ["foo", 42, true, null, {"nested": "obj"}, ["inner"]],
    //   "access": {"permissions": ["vm_read", "vm_write"]},
    //   "empty_arr": [],
    //   "vm_access": {"tenant_id": {"project_id": 1, "account_id": 1}}
    // }
    let with_array_fields = Token::parse("eyJ0eXAiOiJKV1QiLCJhbGciOiJSUzI1NiIsImtpZCI6ImZmZi1sQjl3In0.eyJpc3MiOiJ0ZXN0IiwiaWF0IjoxNzI1NjI1MzMyLCJleHAiOjE3MjU2MjkyMzIsIm5hbWUiOiJUZXN0Iiwicm9sZXMiOlsicmVhZCIsIndyaXRlIiwiYWRtaW4iXSwiZ3JvdXBfaWRzIjpbMTAwLDIwMCwzMDBdLCJtaXhlZCI6WyJmb28iLDQyLHRydWUsbnVsbCx7Im5lc3RlZCI6Im9iaiJ9LFsiaW5uZXIiXV0sImFjY2VzcyI6eyJwZXJtaXNzaW9ucyI6WyJ2bV9yZWFkIiwidm1fd3JpdGUiXX0sImVtcHR5X2FyciI6W10sInZtX2FjY2VzcyI6eyJ0ZW5hbnRfaWQiOnsicHJvamVjdF9pZCI6MSwiYWNjb3VudF9pZCI6MX19fQ.hhI4capDL1wIfEiTP-biVzszFj55yBR_zRUcEisommXSs-whv1XvCMgUc_KGHj0pzO-YpKVooitfgA6PjNp82xFvCvlEsNI96kN-YKyn4wQShzswXJG_mQdYPhSPoD0UzdDXE6soNzgaMjGxpPA6sOhRGJtAKa0BR-eQgIS-8vcI5P4ymX-Geer1XjHM5I2rsPdKFxrwLec2l1qCTYqWuzS7gb3GH_19lBN13IJXdVmu8zXueVXOq_z9TgQVtQQtaWIW1-URmNk3tOvu78_lDjc1W0e7GtevOdkXl7a6NMtD-fl2Gh-S_shJHApqs93JIkdV6QABoH_Uvt9bTMFsmA", false).unwrap();
    let f = |token: &Token, claims: &[(&str, &str)], want: bool| {
        let claims = claims.iter().map(|(k, v)| Claim::new(k, v).unwrap()).collect::<Vec<_>>();
        assert_eq!(token.match_claims(&claims), want, "{claims:?}");
    };

    f(&with_str_fields, &[("name", "Zakhar")], true);
    // multiple fields with array and nested maps
    f(&with_str_fields, &[("name", "Zakhar"), ("security.permissions.1.write", "true")], true);
    // multiple fields with float and escaped dot
    f(
        &with_str_fields,
        &[("name", "Zakhar"), (r"key\.with\.dot", "issuer"), ("vm_access.tenant_id.project_id", "5")],
        true,
    );
    // with scope slice match
    f(&with_str_fields, &[("name", "Zakhar"), ("scope", "openid vm")], true);
    // complex key do not match
    f(&with_str_fields, &[("name", "Zakhar"), ("security.nested_array.values", r#"["read","write"]"#)], false);
    // string array element match via an index path
    f(&with_str_fields, &[("security.nested_array.0.values", "read")], true);
    // checking array of hashmaps against a string
    f(&with_str_fields, &[("security.permissions", "read")], false);
    // key not found
    f(&with_str_fields, &[("name", "Zakhar"), ("missing_key", "true")], false);
    // with scope string and tenant_id
    f(
        &with_object_fields,
        &[("name", "Zakhar"), ("scope", "openid vm"), ("vm_access.tenant_id.account_id", "1")],
        true,
    );
    // with extra_labels and float match
    f(&with_object_fields, &[("ver", "2"), ("vm_access.extra_labels.key", "value")], true);
    // with dot escaped
    f(&with_object_fields, &[("name", "Zakhar"), (r"dict\.with_dot.key", "value")], true);
    // match re
    f(&with_object_fields, &[("vm_access.tenant_id.project_id", "(1|3|5)")], true);
    // negative re
    f(&with_object_fields, &[("vm_access.tenant_id.project_id", "[^1-5]")], false);
    // not match re
    f(&with_object_fields, &[("vm_access.tenant_id.project_id", "(10|11)")], false);
    // string array
    f(&with_array_fields, &[("roles", "^read$")], true);
    f(&with_array_fields, &[("roles", "^admin$")], true);
    f(&with_array_fields, &[("roles", "^nobody$")], false);
    f(&with_array_fields, &[("roles", "^(read|write)$")], true);
    f(&with_array_fields, &[("roles", "wr.*")], true);
    // numeric array
    f(&with_array_fields, &[("group_ids", "^200$")], true);
    f(&with_array_fields, &[("group_ids", "^999$")], false);
    // nested array via a dot path
    f(&with_array_fields, &[("access.permissions", "^vm_read$")], true);
    f(&with_array_fields, &[("access.permissions", "^vm_delete$")], false);
    // mixed array
    // hashmaps and nested arrays are skipped
    f(&with_array_fields, &[("mixed", "^foo$")], true);
    f(&with_array_fields, &[("mixed", "^42$")], true);
    f(&with_array_fields, &[("mixed", "^true$")], true);
    f(&with_array_fields, &[("mixed", "^obj$")], false);
    f(&with_array_fields, &[("mixed", "^inner$")], false);
    // empty array
    f(&with_array_fields, &[("empty_arr", ".*")], false);
    // array claim combined with scalar claim
    f(&with_array_fields, &[("name", "Test"), ("roles", "admin")], true);
    f(&with_array_fields, &[("name", "Test"), ("roles", "^nobody$")], false);
    // GHSA-f99m-22fh-qw96: match_claims patterns must be anchored to the full claim value,
    // not evaluated as substring searches. The token's security.audit.user_id is 100.
    // An unanchored pattern "(0|1|2)" matches "100" because "100" contains "0" and "1",
    // wrongly routing account 100 to the tenant-0/1/2 backend.
    f(&with_str_fields, &[("security.audit.user_id", "0|1|2")], false);
}
