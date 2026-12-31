use std::collections::HashMap;

use esm_http::tls::TlsConfig;

use super::*;
use crate::Context;
use crate::testutil::{Answer, Received, Server};

type Vars = HashMap<&'static str, String>;

fn new_provider(config: &str, profile: &str, vars: &Vars) -> Result<Provider> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config").to_str().unwrap().to_owned();
    std::fs::write(&path, config).unwrap();
    let env = |name: &str| vars.get(name).cloned();
    let config = SharedConfig::load(&path, "/nonexistent", &env);
    let http = HttpClient::new(&Context::default(), "test_s3_client", TlsConfig::default());
    let selected = if profile.is_empty() { "default" } else { profile };
    Provider::new(http, &config, profile, selected, "eu-west-1", &env)
}

fn in_an_hour() -> String {
    let secs = clock::now_secs() as i64 + 3600;
    let compact = esm_util::timeutil::format_compact_date_time(secs);
    let (d, t) = compact.split_at(8);
    format!("{}-{}-{}T{}:{}:{}Z", &d[..4], &d[4..6], &d[6..], &t[..2], &t[2..4], &t[4..])
}

/// STS, a container endpoint and the instance metadata.
fn serve() -> Server {
    Server::start(|r: &Received| {
        let expiration = in_an_hour();
        let json = |key: &str| {
            format!(
                r#"{{"Code":"Success","AccessKeyId":"{key}","SecretAccessKey":"s","Token":"t","Expiration":"{expiration}"}}"#
            )
        };
        match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/") => {
                let form = Values::parse(r.body_str());
                let action = form.get("Action");
                let id = format!("{}-{}", form.get("RoleArn"), form.get("RoleSessionName"));
                Answer::new(
                    200,
                    format!(
                        "<{action}Response><{action}Result><Credentials><AccessKeyId>{id}</AccessKeyId><SecretAccessKey>s</SecretAccessKey><SessionToken>t</SessionToken><Expiration>{expiration}</Expiration></Credentials></{action}Result></{action}Response>"
                    ),
                )
            }
            ("GET", "/container") => {
                assert_eq!(r.headers.value("Authorization"), "auth");
                Answer::new(200, json("container"))
            }
            ("PUT", "/latest/api/token") => Answer::new(200, "session"),
            ("GET", path) => {
                assert_eq!(r.headers.value("X-Aws-Ec2-Metadata-Token"), "session");
                match path.strip_prefix("/latest/meta-data/iam/security-credentials/").unwrap() {
                    "" => Answer::new(200, "role1\nrole2"),
                    role => Answer::new(200, json(role)),
                }
            }
            _ => Answer::new(404, ""),
        }
    })
}

#[test]
fn credentials_from_all_sources() {
    let server = serve();
    let dir = tempfile::tempdir().unwrap();
    let token_file = dir.path().join("token").to_str().unwrap().to_owned();
    std::fs::write(&token_file, "jwt").unwrap();
    let f = |config: &str, profile: &str, vars: &[(&'static str, &str)], want: &str| {
        let mut vars: Vars = vars.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
        vars.insert("AWS_ENDPOINT_URL_STS", server.url.clone());
        vars.insert("AWS_EC2_METADATA_SERVICE_ENDPOINT", server.url.clone());
        let provider = new_provider(config, profile, &vars).unwrap();
        assert_eq!(provider.credentials().unwrap().access_key, want, "{config:?}");
        // The next call uses the cached credentials.
        server.take_requests();
        provider.credentials().unwrap();
        assert!(server.take_requests().is_empty());
    };
    let keys = [("AWS_ACCESS_KEY_ID", "env"), ("AWS_SECRET_ACCESS_KEY", "s")];
    let default = "[default]\naws_access_key_id=file\naws_secret_access_key=s\n";
    f(default, "", &keys, "env");
    f(default, "default", &keys, "file");
    f(default, "", &[("AWS_ACCESS_KEY_ID", "partial")], "file");
    f("", "", &[], "role1");
    let url = format!("{}/container", server.url);
    f(
        "",
        "",
        &[("AWS_CONTAINER_CREDENTIALS_FULL_URI", &url), ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "auth")],
        "container",
    );
    let web =
        [("AWS_WEB_IDENTITY_TOKEN_FILE", token_file.as_str()), ("AWS_ROLE_ARN", "arn"), ("AWS_ROLE_SESSION_NAME", "n")];
    f(default, "", &web, "arn-n");
    let chain = format!(
        "{default}[profile a]\nrole_arn=A\nsource_profile=b\nrole_session_name=x\n[profile b]\nrole_arn=B\nrole_session_name=y\nsource_profile=default\n"
    );
    f(&chain, "a", &[], "A-x");
    f(
        "[profile a]\nrole_arn=A\nsource_profile=a\nrole_session_name=x\naws_access_key_id=k\naws_secret_access_key=s\n",
        "a",
        &[],
        "A-x",
    );
    f("[profile a]\nrole_arn=A\ncredential_source=Environment\nrole_session_name=x\n", "a", &keys, "A-x");
    let process = r#"[default]
credential_process = echo '{"Version":1,"AccessKeyId":"proc","SecretAccessKey":"s"}'
"#;
    f(process, "", &[], "proc");
}

#[test]
fn signs_assume_role_with_the_source_credentials() {
    let server = serve();
    let config = "[default]\nrole_arn=A\nsource_profile=b\nexternal_id=e\nduration_seconds=3600\n[profile b]\naws_access_key_id=src\naws_secret_access_key=s\n";
    let vars = Vars::from([("AWS_ENDPOINT_URL_STS", server.url.clone())]);
    new_provider(config, "", &vars).unwrap().credentials().unwrap();
    let r = server.take_requests().pop().unwrap();
    assert!(r.headers.value("Authorization").contains("Credential=src/"));
    let form = Values::parse(r.body_str());
    assert_eq!((form.get("ExternalId"), form.get("DurationSeconds")), ("e", "3600"));
    assert!(form.get("RoleSessionName").starts_with("aws-go-sdk-"));
}

#[test]
fn rejects_invalid_settings() {
    let f = |config: &str, profile: &str, vars: &[(&'static str, &str)], want: &str| {
        let vars: Vars = vars.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
        let result = new_provider(config, profile, &vars).and_then(|p| p.credentials());
        let err = format!("{:#}", result.map(drop).unwrap_err());
        assert!(err.contains(want), "got {err:?}; want {want:?}");
    };
    f("[profile a]\nrole_arn=A\nsource_profile=c\n", "a", &[], "failed to get shared config profile, c");
    f("[profile a]\nsource_profile=c\n", "a", &[], "credential type source_profile requires role_arn, profile a");
    f(
        "[profile a]\nrole_arn=A\nsource_profile=b\n[profile b]\nrole_arn=B\nsource_profile=a\n",
        "a",
        &[("AWS_EC2_METADATA_DISABLED", "true")],
        "access disabled to EC2 IMDS",
    );
    f("[profile a]\nrole_arn=A\nsource_profile=c\ncredential_source=x\n", "a", &[], "only one credential type");
    f("[profile a]\nsso_session=x\n", "a", &[], "uses SSO or a login session, which isn't supported");
    f(
        "",
        "",
        &[("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://192.0.2.1/x")],
        "only loopback/ecs/eks hosts are allowed",
    );
    f("", "", &[("AWS_WEB_IDENTITY_TOKEN_FILE", "/x")], "role ARN is not set");
    f("[default]\ncredential_process=exit 3\n", "", &[], "error in credential_process");
    f("[default]\ncredential_process=echo topsecret\n", "", &[], "wrong version in process output");
}

#[test]
fn errors_hide_responses() {
    let secret = "topsecret";
    for body in [
        format!(r#"{{"AccessKeyId":"","SecretAccessKey":"{secret}"}}"#),
        format!(r#"{{"SecretAccessKey":"{secret}""#),
        format!(r#"{{"AccessKeyId":"a","SecretAccessKey":"{secret}","Expiration":"{secret}"}}"#),
    ] {
        let err = parse_json_credentials(body.as_bytes(), "Token").map(drop).unwrap_err();
        assert!(!format!("{err:#}").contains(secret), "{err:#}");
        for status in [200, 500] {
            let err = parse_sts_response("AssumeRole", status, body.as_bytes()).map(drop).unwrap_err();
            assert!(!format!("{err:#}").contains(secret), "{err:#}");
        }
    }
    let err = parse_json_credentials(br#"{"Code":"Failed","Message":"m"}"#, "Token").map(drop).unwrap_err();
    assert_eq!(err.to_string(), "api error Failed: m");
    let body = b"<ErrorResponse><Error><Code>AccessDenied</Code><Message>no</Message></Error><RequestId>1</RequestId></ErrorResponse>";
    let err = parse_sts_response("AssumeRole", 403, body).map(drop).unwrap_err();
    assert!(err.is::<Permanent>());
    assert_eq!(err.to_string(), "https response error StatusCode: 403, RequestID: 1, api error AccessDenied: no");
}
