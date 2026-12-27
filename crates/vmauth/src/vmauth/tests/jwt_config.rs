//! Ports of `jwt_test.go`.
use serde_json::json;

use super::super::config::parse_auth_config;
use super::super::jwt_users::parse_jwt_users;
use super::super::oidc::OidcDiscovererPool;
use super::*;

const VALID_RSA_PUBLIC_KEY: &str = r"-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAiX7oPWKOWRQsGFEWvwZO
mL2PYsdYUsu9nr0qtPCjxQHUJgLfT3rdKlvKpPFYv7ZmKnqTncg36Wz9uiYmWJ7e
IB5Z+fko8kVIMzarCqVvpAJDzYF/pUii68xvuYoK3L9TIOAeyCXv+prwnr2IH+Mw
9AONzWbRrYoO74XyTE9vMU5qmI/L1VPk+PR8lqPOSptLvzsfoaIk2ED4yK2nRB+6
st+k4nccPqbErqHc8aiXnXfugfnr6b+NPFYUzKsDqkymGOokVijrI8B3jNw6c6Do
zphk+D3wgLsXYHfMcZbXIMqffqm/aB8Qg88OpFOkQ3rd2p6R9+hacnZkfkn3Phiw
yQIDAQAB
-----END PUBLIC KEY-----
";
/// ECDSA with the P-521 curve
const VALID_ECDSA_PUBLIC_KEY: &str = r"-----BEGIN PUBLIC KEY-----
MIGbMBAGByqGSM49AgEGBSuBBAAjA4GGAAQAU9RmtkCRuYTKCyvLlDn5DtBZOHSe
QTa5j9q/oQVpCKqcXVFrH5dgh0GL+P/ZhkeuowPzCZqntGf0+7wPt9OxSJcADVJm
dv92m540MXss8zdHf5qtE0gsu2Ved0R7Z8a8QwGZ/1mYZ+kFGGbdQTlSvRqDySTq
XOtclIk1uhc03oL9nOQ=
-----END PUBLIC KEY-----
";

#[test]
fn jwt_parse_auth_config_failure() {
    let f = |s: &str, expected: &str| {
        let result = parse_auth_config(s.as_bytes())
            .and_then(|mut ac| parse_jwt_users(&mut ac, &mut OidcDiscovererPool::default()));
        let err = result.err().unwrap_or_else(|| panic!("expecting an error for {s}"));
        assert_eq!(format!("{err:#}"), expected);
    };
    let rsa_key = &*format!("{VALID_RSA_PUBLIC_KEY:?}");
    let ecdsa_key = &*format!("{VALID_ECDSA_PUBLIC_KEY:?}");

    // unauthorized_user cannot be used with jwt
    f(
        r"
unauthorized_user:
  jwt: {skip_verify: true}
  url_prefix: http://foo.bar
",
        "field jwt can't be specified for unauthorized_user section",
    );
    // username and jwt in a single config
    f(
        r"
users:
- username: foo
  jwt: {skip_verify: true}
  url_prefix: http://foo.bar
",
        "auth_token, bearer_token, username and password cannot be specified if jwt is set",
    );
    // bearer_token and jwt in a single config
    f(
        r"
users:
- bearer_token: foo
  jwt: {skip_verify: true}
  url_prefix: http://foo.bar
",
        "auth_token, bearer_token, username and password cannot be specified if jwt is set",
    );
    // bearer_token and jwt in a single config
    f(
        r#"
users:
- auth_token: "Foo token"
  jwt: {skip_verify: true}
  url_prefix: http://foo.bar
"#,
        "auth_token, bearer_token, username and password cannot be specified if jwt is set",
    );
    // jwt public_keys or skip_verify must be set, part 1
    f(
        r"
users:
- jwt: {}
  url_prefix: http://foo.bar
",
        "jwt must contain at least a single public key, public_key_files, oidc or have skip_verify=true",
    );
    // jwt public_keys or skip_verify must be set, part 2
    f(
        r"
users:
- jwt: {public_keys: null}
  url_prefix: http://foo.bar
",
        "jwt must contain at least a single public key, public_key_files, oidc or have skip_verify=true",
    );
    // jwt public_keys or skip_verify must be set, part 3
    f(
        r"
users:
- jwt: {public_keys: []}
  url_prefix: http://foo.bar
",
        "jwt must contain at least a single public key, public_key_files, oidc or have skip_verify=true",
    );
    // jwt public_keys, public_key_files or skip_verify must be set
    f(
        r"
users:
- jwt: {public_key_files: []}
  url_prefix: http://foo.bar
",
        "jwt must contain at least a single public key, public_key_files, oidc or have skip_verify=true",
    );
    // invalid public key, part 1
    f(
        r#"
users:
- jwt: {public_keys: [""]}
  url_prefix: http://foo.bar
"#,
        r#"failed to parse key "": failed to decode PEM block containing public key"#,
    );
    // invalid public key, part 2
    f(
        r#"
users:
- jwt: {public_keys: ["invalid"]}
  url_prefix: http://foo.bar
"#,
        r#"failed to parse key "invalid": failed to decode PEM block containing public key"#,
    );
    // invalid public key, part 2
    f(
        &[
            r"
users:
- jwt: 
    public_keys:
    - ",
            rsa_key,
            r"
    - ",
            ecdsa_key,
            r#"
    - "invalid"
  url_prefix: http://foo.bar
"#,
        ]
        .concat(),
        r#"failed to parse key "invalid": failed to decode PEM block containing public key"#,
    );
    // several jwt users
    // invalid public key, part 2
    f(
        &[
            r"
users:
- jwt: 
    public_keys:
    - ",
            rsa_key,
            r"
  url_prefix: http://foo.bar
- jwt:
    public_keys:
    - ",
            ecdsa_key,
            r"
  url_prefix: http://foo.bar
",
        ]
        .concat(),
        r#"duplicate match claims="" found for name="" at idx=1; the previous one is set for name="""#,
    );
    // public key file doesn't exist
    f(
        r"
users:
- jwt: 
    public_key_files: 
    - /path/to/nonexistent/file.pem
  url_prefix: http://foo.bar
",
        r#"cannot read public key from file "/path/to/nonexistent/file.pem": open /path/to/nonexistent/file.pem: no such file or directory"#,
    );
    // public key file invalid
    let dir = tempfile::tempdir().unwrap();
    let public_key_file = dir.path().join("a_public_key.pem");
    std::fs::write(&public_key_file, "invalidPEM").unwrap();
    let public_key_file = public_key_file.to_str().unwrap();
    f(
        &[
            r"
users:
- jwt: 
    public_key_files: 
    - ",
            public_key_file,
            r"
  url_prefix: http://foo.bar
",
        ]
        .concat(),
        &format!(
            r#"cannot parse public key from file "{public_key_file}": failed to parse key "invalidPEM": failed to decode PEM block containing public key"#
        ),
    );
    // unsupported placeholder in a URL path
    f(
        r"
users:
- jwt: 
    skip_verify: true
  url_prefix: http://foo.bar/{{.UnsupportedPlaceholder}}/foo",
        r#"invalid placeholder found in URL request path: "/{{.UnsupportedPlaceholder}}/foo", supported values are: {{.MetricsTenant}}, {{.MetricsAccountID}}, {{.MetricsProjectID}}, {{.MetricsExtraLabels}}, {{.MetricsExtraFilters}}, {{.LogsAccountID}}, {{.LogsProjectID}}, {{.LogsExtraFilters}}, {{.LogsExtraStreamFilters}}"#,
    );
    // unsupported placeholder in a header
    f(
        r#"
users:
- jwt: 
    skip_verify: true
  headers:
    - "AccountID: {{.UnsupportedPlaceholder}}"
  url_prefix: http://foo.bar
"#,
        r#"request header: "AccountID" has unsupported placeholder: "{{.UnsupportedPlaceholder}}", supported values are: {{.MetricsTenant}}, {{.MetricsAccountID}}, {{.MetricsProjectID}}, {{.MetricsExtraLabels}}, {{.MetricsExtraFilters}}, {{.LogsAccountID}}, {{.LogsProjectID}}, {{.LogsExtraFilters}}, {{.LogsExtraStreamFilters}}"#,
    );
    // spaces in templating not allowed
    f(
        r#"
users:
- jwt: 
    skip_verify: true
  headers:
    - "AccountID: {{ .LogsAccountID }}"
  url_prefix: http://foo.bar
"#,
        r#"request header: "AccountID" has unsupported placeholder: "{{ .LogsAccountID }}", supported values are: {{.MetricsTenant}}, {{.MetricsAccountID}}, {{.MetricsProjectID}}, {{.MetricsExtraLabels}}, {{.MetricsExtraFilters}}, {{.LogsAccountID}}, {{.LogsProjectID}}, {{.LogsExtraFilters}}, {{.LogsExtraStreamFilters}}"#,
    );
    // placeholder must match the entire header value
    f(
        r#"
users:
- jwt: 
    skip_verify: true
  headers:
    - "AccountID: foo {{.MetricsAccountID}}"
  url_prefix: http://foo.bar
"#,
        r#"request header: "AccountID" has unsupported placeholder: "foo {{.MetricsAccountID}}", supported values are: {{.MetricsTenant}}, {{.MetricsAccountID}}, {{.MetricsProjectID}}, {{.MetricsExtraLabels}}, {{.MetricsExtraFilters}}, {{.LogsAccountID}}, {{.LogsProjectID}}, {{.LogsExtraFilters}}, {{.LogsExtraStreamFilters}}"#,
    );
    // oidc is not an object
    f(
        r#"
users:
- jwt: 
    oidc: "not an object"
  url_prefix: http://foo.bar
"#,
        r"cannot unmarshal AuthConfig data: yaml: unmarshal errors:
  line 4: cannot unmarshal !!str `not an ...` into main.oidcConfig",
    );
    // oidc issuer empty
    f(
        r"
users:
- jwt: 
    oidc: {}
  url_prefix: http://foo.bar
",
        "oidc issuer cannot be empty",
    );
    // oidc issuer invalid urls
    f(
        r#"
users:
- jwt: 
    oidc:
      issuer: "::invalid-url"
  url_prefix: http://foo.bar
"#,
        r#"oidc issuer "::invalid-url" must be a valid URL"#,
    );
    // oidc issuer invalid urls
    f(
        r#"
users:
- jwt: 
    oidc:
      issuer: "invalid-url"
  url_prefix: http://foo.bar
"#,
        r#"oidc issuer "invalid-url" must have http or https scheme"#,
    );
    // oidc and public_keys are not allowed
    f(
        &[
            r"
users:
- jwt: 
    public_keys:
    - ",
            rsa_key,
            r"
    oidc: 
      issuer: https://example.com
  url_prefix: http://foo.bar
",
        ]
        .concat(),
        "jwt with oidc cannot contain public keys or have skip_verify=true",
    );
    // oidc and skip_verify are not allowed
    f(
        r"
users:
- jwt: 
    skip_verify: true
    oidc: 
      issuer: https://example.com
  url_prefix: http://foo.bar
",
        "jwt with oidc cannot contain public keys or have skip_verify=true",
    );
    // duplicate claims
    f(
        r"
users:
- jwt:
    skip_verify: true
    match_claims:
     team: ops
  name: user-1
  url_prefix: http://foo.bar
- jwt:
    skip_verify: true
    match_claims:
     team: ops
  name: user-2
  url_prefix: http://foo.bar",
        r#"duplicate match claims="team=ops" found for name="user-2" at idx=1; the previous one is set for name="user-1""#,
    );
}

#[test]
fn jwt_parse_auth_config_success() {
    let f = |s: &str| {
        let mut ac = parse_auth_config(s.as_bytes()).unwrap_or_else(|e| panic!("unexpected error: {e:#} for {s}"));
        let mut oidc = OidcDiscovererPool::default();
        let users = parse_jwt_users(&mut ac, &mut oidc).unwrap_or_else(|e| panic!("unexpected error: {e:#} for {s}"));
        oidc.start_discovery();
        for user in users {
            let config = user.info.jwt.as_ref().expect("unexpected missing jwt config");
            let has_pool = config.verifier_pool.read().is_some();
            assert_eq!(has_pool, !config.skip_verify, "unexpected verifier pool for {s}");
        }
        oidc.stop_discovery();
    };
    let rsa_key = &*format!("{VALID_RSA_PUBLIC_KEY:?}");
    let ecdsa_key = &*format!("{VALID_ECDSA_PUBLIC_KEY:?}");

    f(&[
        r"
users:
- jwt:
    public_keys:
    - ",
        rsa_key,
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());
    f(&[
        r"
users:
- jwt:
    public_keys:
    - ",
        ecdsa_key,
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());
    f(&[
        r"
users:
- jwt:
    public_keys:
    - ",
        rsa_key,
        r"
    - ",
        ecdsa_key,
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());
    // metrics header placeholders
    f(r#"
users:
- jwt:
    skip_verify: true
  headers:
  - "MetricsAccountID: {{.MetricsAccountID}}"
  - "MetricsProjectID: {{.MetricsProjectID}}"
  url_prefix: http://foo.bar
"#);
    // logs header placeholders
    f(r#"
users:
- jwt:
    skip_verify: true
  headers:
  - "LogsAccountID: {{.LogsAccountID}}"
  - "LogsProjectID: {{.LogsProjectID}}"
  url_prefix: http://foo.bar
"#);
    // combined with other auth methods
    f(r"
users:
- username: foo
  password: bar
  url_prefix: http://foo.bar

- jwt:
    skip_verify: true
  url_prefix: http://foo.bar

- bearer_token: foo
  url_prefix: http://foo.bar
");
    let dir = tempfile::tempdir().unwrap();
    let write_key = |name: &str, key: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, key).unwrap();
        format!("{path:?}")
    };
    let rsa_key_file = &*write_key("rsa_public_key.pem", VALID_RSA_PUBLIC_KEY);
    let ecdsa_key_file = &*write_key("ecdsa_public_key.pem", VALID_ECDSA_PUBLIC_KEY);

    // Test single public key file
    f(&[
        r"
users:
- jwt:
    public_key_files:
    - ",
        rsa_key_file,
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());
    // Test multiple public key files
    f(&[
        r"
users:
- jwt:
    public_key_files:
    - ",
        rsa_key_file,
        r"
    - ",
        ecdsa_key_file,
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());
    // Test combined inline keys and files
    f(&[
        r"
users:
- jwt:
    public_keys:
    - ",
        ecdsa_key,
        r"
    public_key_files:
    - ",
        rsa_key_file,
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());

    // oidc stub server
    let idp = Backend::start(|r| {
        let url = format!("http://{}", r.host);
        match r.target.as_str() {
            "/.well-known/openid-configuration" => {
                BackendResponse::text(json!({"issuer": url, "jwks_uri": format!("{url}/jwks")}).to_string())
            }
            // generated by https://jwkset.com/generate
            "/jwks" => BackendResponse::text(include_str!("testdata/jwks.json")),
            _ => BackendResponse::status(404),
        }
    });
    f(&[
        r"
users:
- jwt:
    oidc:
      issuer: ",
        &idp.url(),
        r"
  url_prefix: http://foo.bar
",
    ]
    .concat());
    // multiple match claims
    f(&[
        r"
users:
- jwt:
   match_claims:
    role: ro
    team: dev
   public_keys:
    - ",
        rsa_key,
        r"
  url_prefix: http://foo.bar
- jwt:
   match_claims:
      role: admin
      team: dev
   public_key_files:
    - ",
        rsa_key_file,
        r"
    - ",
        ecdsa_key_file,
        r"
  url_prefix: http://foo.bar
- jwt:
   match_claims:
     role: viewer
     team: dev
     department: ceo
   skip_verify: true
  url_prefix: http://foo.bar


",
    ]
    .concat());
}
