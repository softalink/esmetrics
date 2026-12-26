use std::collections::HashMap;
use std::sync::Arc;

use super::*;
use crate::client::RoundTripper;

mod leaks;

fn ms(rfc3339: &str) -> Option<i64> {
    Some(timeutil::parse_time_msec(rfc3339).unwrap())
}

/// Answers by the `Action` query parameter.
struct FakeRoundTripper {
    responses: HashMap<String, String>,
}

impl RoundTripper for FakeRoundTripper {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        let action = request.url.query().get("Action").to_owned();
        match self.responses.get(&action) {
            Some(body) => Ok(Response::new(200, body.as_str())),
            None => bail!("unexpected action: {action:?}"),
        }
    }
}

fn fake_client(responses: &[(&str, &str)]) -> Client {
    let responses = responses.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    Client::new(Arc::new(FakeRoundTripper { responses }))
}

fn set_env(name: &str, value: &std::path::Path) {
    TEST_ENV.with_borrow_mut(|env| env.insert(name.to_owned(), value.display().to_string()));
}

/// Keeps the host's AWS environment out of a test.
fn clear_env() {
    TEST_ENV.with_borrow_mut(|env| {
        for name in ["AWS_CONTAINER_CREDENTIALS_FULL_URI", "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"] {
            env.insert(name.to_owned(), String::new());
        }
    });
}

#[test]
fn parse_metadata_security_credentials_failure() {
    let f = |s: &str| assert!(parse_metadata_security_credentials(s.as_bytes()).is_err(), "{s:?}");
    f("");
    f("foobar");
}

#[test]
fn parse_metadata_security_credentials_success() {
    // See https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/iam-roles-for-amazon-ec2.html
    let s = r#"{
  "Code" : "Success",
  "LastUpdated" : "2012-04-26T16:39:16Z",
  "Type" : "AWS-HMAC",
  "AccessKeyId" : "ASIAIOSFODNN7EXAMPLE",
  "SecretAccessKey" : "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
  "Token" : "token",
  "Expiration" : "2017-05-17T15:09:54Z"
}"#;
    let creds = parse_metadata_security_credentials(s.as_bytes()).unwrap();
    assert_eq!(
        creds,
        Credentials {
            access_key_id: r#"ASIAIOSFODNN7EXAMPLE"#.to_owned(),
            secret_access_key: r#"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"#.to_owned(),
            token: r#"token"#.to_owned(),
            expiration: ms("2017-05-17T15:09:54Z"),
        }
    );
}

#[test]
fn parse_arn_credentials_failure() {
    let f = |s: &str| assert!(parse_arn_credentials(s.as_bytes(), "").is_err(), "{s:?}");
    f("");
    f("foobar");
}

#[test]
fn get_api_credentials() {
    clear_env();
    let assume = r#"
<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleResult>
    <AssumedRoleUser>
      <Arn>arn:aws:sts::123456789012:assumed-role/demo/TestAR</Arn>
      <AssumedRoleId>ARO123EXAMPLE123:TestAR</AssumedRoleId>
    </AssumedRoleUser>
    <Credentials>
      <AccessKeyId>ROLEACCESSKEYID</AccessKeyId>
      <SecretAccessKey>ROLESECRETACCESSKEY</SecretAccessKey>
      <SessionToken>ROLETOKEN</SessionToken>
      <Expiration>2019-11-09T13:34:41Z</Expiration>
    </Credentials>
    <PackedPolicySize>6</PackedPolicySize>
  </AssumeRoleResult>
  <ResponseMetadata>
    <RequestId>c6104cbe-af31-11e0-8154-cbc7ccf896c7</RequestId>
  </ResponseMetadata>
</AssumeRoleResponse>
"#;
    let web_identity = r#"
<AssumeRoleWithWebIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleWithWebIdentityResult>
    <Audience>sts.amazonaws.com</Audience>
    <AssumedRoleUser>
      <AssumedRoleId>AROA2X6NOXN27E3OGMK3T:vmagent-ec2-discovery</AssumedRoleId>
      <Arn>arn:aws:sts::111111111:assumed-role/eks-role-9N0EFKEDJ1X/vmagent-ec2-discovery</Arn>
    </AssumedRoleUser>
    <Provider>arn:aws:iam::111111111:oidc-provider/oidc.eks.eu-west-1.amazonaws.com/id/111111111</Provider>
    <Credentials>
      <AccessKeyId>IRSAACCESSKEYID</AccessKeyId>
      <SecretAccessKey>IRSASECRETACCESSKEY</SecretAccessKey>
      <SessionToken>IRSATOKEN</SessionToken>
      <Expiration>2021-03-01T13:38:15Z</Expiration>
    </Credentials>      
    <SubjectFromWebIdentityToken>system:serviceaccount:default:vmagent</SubjectFromWebIdentityToken>
  </AssumeRoleWithWebIdentityResult>
  <ResponseMetadata>    
    <RequestId>1214124-7bb0-4673-ad6d-af9e67fc1141</RequestId>
  </ResponseMetadata>
</AssumeRoleWithWebIdentityResponse>
"#;
    let f = |mut config: Config, expected: Credentials| {
        let dir = tempfile::tempdir().unwrap();
        if !config.web_token_path.is_empty() {
            let path = dir.path().join(&config.web_token_path);
            std::fs::write(&path, "webtoken").unwrap();
            config.web_token_path = path.display().to_string();
        }
        config.client = fake_client(&[("AssumeRole", assume), ("AssumeRoleWithWebIdentity", web_identity)]);
        assert_eq!(config.get_api_credentials().unwrap(), expected);
    };
    // static credentials
    f(
        Config {
            default_access_key: "staticAccessKey".to_owned(),
            default_secret_key: "staticSecretKey".to_owned(),
            ..Config::default()
        },
        Credentials {
            access_key_id: r#"staticAccessKey"#.to_owned(),
            secret_access_key: r#"staticSecretKey"#.to_owned(),
            ..Credentials::default()
        },
    );
    // static credentials with webtoken defined
    f(
        Config {
            default_access_key: "staticAccessKey".to_owned(),
            default_secret_key: "staticSecretKey".to_owned(),
            irsa_role_arn: "irsarole".to_owned(),
            web_token_path: "somepath".to_owned(),
            ..Config::default()
        },
        Credentials {
            access_key_id: r#"staticAccessKey"#.to_owned(),
            secret_access_key: r#"staticSecretKey"#.to_owned(),
            ..Credentials::default()
        },
    );
    // static credentials with role assume
    f(
        Config {
            role_arn: "somerole".to_owned(),
            default_access_key: "staticAccessKey".to_owned(),
            default_secret_key: "staticSecretKey".to_owned(),
            ..Config::default()
        },
        Credentials {
            access_key_id: r#"ROLEACCESSKEYID"#.to_owned(),
            secret_access_key: r#"ROLESECRETACCESSKEY"#.to_owned(),
            token: r#"ROLETOKEN"#.to_owned(),
            expiration: ms("2019-11-09T13:34:41Z"),
        },
    );
    // webtoken credentials
    f(
        Config {
            sts_endpoint: "http://stsendpoint".to_owned(),
            irsa_role_arn: "irsarole".to_owned(),
            web_token_path: "tokenpath".to_owned(),
            ..Config::default()
        },
        Credentials {
            access_key_id: r#"IRSAACCESSKEYID"#.to_owned(),
            secret_access_key: r#"IRSASECRETACCESSKEY"#.to_owned(),
            token: r#"IRSATOKEN"#.to_owned(),
            expiration: ms("2021-03-01T13:38:15Z"),
        },
    );
    // webtoken credentials with assume role
    f(
        Config {
            role_arn: "somerole".to_owned(),
            sts_endpoint: "http://stsendpoint".to_owned(),
            irsa_role_arn: "irsarole".to_owned(),
            web_token_path: "tokenpath".to_owned(),
            ..Config::default()
        },
        Credentials {
            access_key_id: r#"ROLEACCESSKEYID"#.to_owned(),
            secret_access_key: r#"ROLESECRETACCESSKEY"#.to_owned(),
            token: r#"ROLETOKEN"#.to_owned(),
            expiration: ms("2019-11-09T13:34:41Z"),
        },
    );
}

#[test]
fn parse_arn_credentials_success() {
    let f = |data: &str, role: &str, expected: Credentials| {
        assert_eq!(parse_arn_credentials(data.as_bytes(), role).unwrap(), expected);
    };
    // See https://docs.aws.amazon.com/STS/latest/APIReference/API_AssumeRole.html
    let s = r#"<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleResult>
    <AssumedRoleUser>
      <Arn>arn:aws:sts::123456789012:assumed-role/demo/TestAR</Arn>
      <AssumedRoleId>ARO123EXAMPLE123:TestAR</AssumedRoleId>
    </AssumedRoleUser>
    <Credentials>
      <AccessKeyId>ASIAIOSFODNN7EXAMPLE</AccessKeyId>
      <SecretAccessKey>wJalrXUtnFEMI/K7MDENG/bPxRfiCYzEXAMPLEKEY</SecretAccessKey>
      <SessionToken>
       AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22wDOk4x4HIZ8j4FZTwdQW
       LWsKWHGBuFqwAeMicRXmxfpSPfIeoIYRqTflfKD8YUuwthAx7mSEI/qkPpKPi/kMcGd
       QrmGdeehM4IC1NtBmUpp2wUE8phUZampKsburEDy0KPkyQDYwT7WZ0wq5VSXDvp75YU
       9HFvlRd8Tx6q6fE8YQcHNVXAkiY9q6d+xo0rKwT38xVqr7ZD0u0iPPkUL64lIZbqBAz
       +scqKmlzm8FDrypNC9Yjc8fPOLn9FX9KSYvKTr4rvx3iSIlTJabIQwj2ICCR/oLxBA==
      </SessionToken>
      <Expiration>2019-11-09T13:34:41Z</Expiration>
    </Credentials>
    <PackedPolicySize>6</PackedPolicySize>
  </AssumeRoleResult>
  <ResponseMetadata>
    <RequestId>c6104cbe-af31-11e0-8154-cbc7ccf896c7</RequestId>
  </ResponseMetadata>
</AssumeRoleResponse>
"#;
    let s2 = r#"<AssumeRoleWithWebIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleWithWebIdentityResult>
    <Audience>sts.amazonaws.com</Audience>
    <AssumedRoleUser>
      <AssumedRoleId>AROA2X6NOXN27E3OGMK3T:vmagent-ec2-discovery</AssumedRoleId>
      <Arn>arn:aws:sts::111111111:assumed-role/eks-role-9N0EFKEDJ1X/vmagent-ec2-discovery</Arn>
    </AssumedRoleUser>
    <Provider>arn:aws:iam::111111111:oidc-provider/oidc.eks.eu-west-1.amazonaws.com/id/111111111</Provider>
    <Credentials>
      <AccessKeyId>ASIABYASSDASF</AccessKeyId>
      <SecretAccessKey>asffasfasf/RvxIQpCid4iRMGm56nnRs2oKgV</SecretAccessKey>
      <SessionToken>asfafsassssssssss/MlyKUPOYAiEAq5HgS19Mf8SJ3kIKU3NCztDeZW5EUW4NrPrPyXQ8om0q/AQIjv//////////</SessionToken>
      <Expiration>2021-03-01T13:38:15Z</Expiration>
    </Credentials>
    <SubjectFromWebIdentityToken>system:serviceaccount:default:vmagent</SubjectFromWebIdentityToken>
  </AssumeRoleWithWebIdentityResult>
  <ResponseMetadata>
    <RequestId>1214124-7bb0-4673-ad6d-af9e67fc1141</RequestId>
  </ResponseMetadata>
</AssumeRoleWithWebIdentityResponse>"#;
    f(
        s,
        "AssumeRole",
        Credentials {
            access_key_id: r#"ASIAIOSFODNN7EXAMPLE"#.to_owned(),
            secret_access_key: r#"wJalrXUtnFEMI/K7MDENG/bPxRfiCYzEXAMPLEKEY"#.to_owned(),
            token: r#"
       AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22wDOk4x4HIZ8j4FZTwdQW
       LWsKWHGBuFqwAeMicRXmxfpSPfIeoIYRqTflfKD8YUuwthAx7mSEI/qkPpKPi/kMcGd
       QrmGdeehM4IC1NtBmUpp2wUE8phUZampKsburEDy0KPkyQDYwT7WZ0wq5VSXDvp75YU
       9HFvlRd8Tx6q6fE8YQcHNVXAkiY9q6d+xo0rKwT38xVqr7ZD0u0iPPkUL64lIZbqBAz
       +scqKmlzm8FDrypNC9Yjc8fPOLn9FX9KSYvKTr4rvx3iSIlTJabIQwj2ICCR/oLxBA==
      "#
            .to_owned(),
            expiration: ms("2019-11-09T13:34:41Z"),
        },
    );
    f(
        s2,
        "AssumeRoleWithWebIdentity",
        Credentials {
            access_key_id: r#"ASIABYASSDASF"#.to_owned(),
            secret_access_key: r#"asffasfasf/RvxIQpCid4iRMGm56nnRs2oKgV"#.to_owned(),
            token: r#"asfafsassssssssss/MlyKUPOYAiEAq5HgS19Mf8SJ3kIKU3NCztDeZW5EUW4NrPrPyXQ8om0q/AQIjv//////////"#
                .to_owned(),
            expiration: ms("2021-03-01T13:38:15Z"),
        },
    );
}

#[test]
fn read_section() {
    let f = |data: &str, section: &str, expected: &[(&str, &str)]| {
        let result = crate::awsapi::credentials_file::read_section(data.as_bytes(), section);
        let expected =
            (!expected.is_empty()).then(|| expected.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect());
        assert_eq!(result, expected, "{section:?}");
    };
    // missing section
    f("[foo]\nkey=val\n", "spoon", &[]);
    // happy path
    f(
        "[default]\naws_access_key_id = HESOYAM\naws_secret_access_key = BAGUVIX\n",
        " default ",
        &[("aws_access_key_id", "HESOYAM"), ("aws_secret_access_key", "BAGUVIX")],
    );
    // comments and blank lines are skipped
    f(
        "# some comment\n[default]\n\npipeline = green\ntests = well written and stable",
        "default",
        &[("pipeline", "green"), ("tests", "well written and stable")],
    );
    // profile prefix used in config file
    f(
        "[profile account-one]\nsource_profile = root\nrole_arn = arn:aws:iam::000000000001:role/prometheus\n",
        "profile account-one",
        &[("source_profile", "root"), ("role_arn", "arn:aws:iam::000000000001:role/prometheus")],
    );
    // multiple sections - only the matching one is returned
    f("[default]\nregion=us-east-1\n[profile foo]\nrole_arn=arn:foo\n", "profile foo", &[("role_arn", "arn:foo")]);
    // quirky line endings just in case
    f("[test]\r\nfoo=bar\r\nbeep=boop\r\n", "test", &[("foo", "bar"), ("beep", "boop")]);
}

#[test]
fn read_aws_config_file() {
    let f = |content: &str, profile: &str, source_profile: &str, role_arn: &str| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config");
        std::fs::write(&path, content).unwrap();
        set_env("AWS_CONFIG_FILE", &path);
        let got = crate::awsapi::credentials_file::read_aws_config_file(profile).unwrap();
        assert_eq!(got, (source_profile.to_owned(), role_arn.to_owned()), "{profile}");
    };
    // profile with source_profile and role_arn
    f(
        "[profile account-one]\nsource_profile = root\nrole_arn = arn:aws:iam::111:role/r\n",
        "account-one",
        "root",
        "arn:aws:iam::111:role/r",
    );
    // default profile
    f("[default]\nrole_arn = arn:aws:iam::222:role/r\n", "default", "", "arn:aws:iam::222:role/r");
    // profile not found returns empty strings
    f("[profile other]\nrole_arn = arn:foo\n", "missing", "", "");
}

#[test]
fn read_shared_credentials() {
    let f = |content: &str, profile: &str, expected: Option<Credentials>| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials");
        std::fs::write(&path, content).unwrap();
        set_env("AWS_SHARED_CREDENTIALS_FILE", &path);
        assert_eq!(crate::awsapi::credentials_file::read_shared_credentials(profile).unwrap(), expected, "{profile}");
    };
    // basic credentials
    f(
        "[root]\naws_access_key_id = AKID\naws_secret_access_key = SECRET\n",
        "root",
        Some(Credentials {
            access_key_id: r#"AKID"#.to_owned(),
            secret_access_key: r#"SECRET"#.to_owned(),
            ..Credentials::default()
        }),
    );
    // credentials with session token
    f(
        "[root]\naws_access_key_id = AKID\naws_secret_access_key = SECRET\naws_session_token = TOKEN\n",
        "root",
        Some(Credentials {
            access_key_id: r#"AKID"#.to_owned(),
            secret_access_key: r#"SECRET"#.to_owned(),
            token: r#"TOKEN"#.to_owned(),
            ..Credentials::default()
        }),
    );
    // profile not found
    f("[other]\naws_access_key_id = AKID\naws_secret_access_key = SECRET\n", "missing", None);
}

#[test]
fn get_api_credentials_with_profile() {
    clear_env();
    let assume = r#"
<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleResult>
    <Credentials>
      <AccessKeyId>PROFILEROLEID</AccessKeyId>
      <SecretAccessKey>PROFILEROLESECRET</SecretAccessKey>
      <SessionToken>PROFILEROLETOKEN</SessionToken>
      <Expiration>2025-01-01T00:00:00Z</Expiration>
    </Credentials>
  </AssumeRoleResult>
  <ResponseMetadata><RequestId>test</RequestId></ResponseMetadata>
</AssumeRoleResponse>
"#;
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config");
    std::fs::write(
        &config_path,
        "[profile myprofile]\nsource_profile = root\nrole_arn = arn:aws:iam::123:role/myrole\n",
    )
    .unwrap();
    let creds_path = dir.path().join("credentials");
    std::fs::write(&creds_path, "[root]\naws_access_key_id = ROOTAKID\naws_secret_access_key = ROOTSECRET\n").unwrap();
    set_env("AWS_CONFIG_FILE", &config_path);
    set_env("AWS_SHARED_CREDENTIALS_FILE", &creds_path);

    let config = Config {
        profile: "myprofile".to_owned(),
        sts_endpoint: "http://sts.fake".to_owned(),
        client: fake_client(&[("AssumeRole", assume)]),
        ..Config::default()
    };
    assert_eq!(
        config.get_api_credentials().unwrap(),
        Credentials {
            access_key_id: r#"PROFILEROLEID"#.to_owned(),
            secret_access_key: r#"PROFILEROLESECRET"#.to_owned(),
            token: r#"PROFILEROLETOKEN"#.to_owned(),
            expiration: ms("2025-01-01T00:00:00Z"),
        }
    );
}

#[test]
fn get_fresh_api_credentials_fetches_when_unset() {
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10815
    clear_env();
    let response = r#"
<AssumeRoleWithWebIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <AssumeRoleWithWebIdentityResult>
    <Credentials>
      <AccessKeyId>IRSAACCESSKEYID</AccessKeyId>
      <SecretAccessKey>IRSASECRETACCESSKEY</SecretAccessKey>
      <SessionToken>IRSATOKEN</SessionToken>
      <Expiration>2026-01-01T00:00:00Z</Expiration>
    </Credentials>
  </AssumeRoleWithWebIdentityResult>
  <ResponseMetadata><RequestId>test</RequestId></ResponseMetadata>
</AssumeRoleWithWebIdentityResponse>
"#;
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("token");
    std::fs::write(&token_path, "webtoken").unwrap();

    let config = Config {
        sts_endpoint: "http://stsendpoint".to_owned(),
        irsa_role_arn: "irsarole".to_owned(),
        web_token_path: token_path.display().to_string(),
        client: fake_client(&[("AssumeRoleWithWebIdentity", response)]),
        ..Config::default()
    };
    assert_eq!(config.fresh_credentials().unwrap().access_key_id, "IRSAACCESSKEYID");
}

struct ImdsRoundTripper {
    role_name: &'static str,
    security_credentials: &'static str,
}

impl RoundTripper for ImdsRoundTripper {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        let path = request.url.path.as_str();
        if request.method == "PUT" && path.ends_with("/api/token") {
            // IMDSv2 session token request
            return Ok(Response::new(200, "fake-imds-token"));
        }
        if path.ends_with("/meta-data/iam/security-credentials/") {
            // Role name listing
            return Ok(Response::new(200, self.role_name));
        }
        if path.ends_with(&format!("/meta-data/iam/security-credentials/{}", self.role_name)) {
            // Security credentials for the role
            return Ok(Response::new(200, self.security_credentials));
        }
        bail!("unexpected IMDS request: {} {}", request.method, request.url)
    }
}

#[test]
fn get_fresh_api_credentials_fetches_imds() {
    // verify that IMDS credentials are fetched when no static keys or IRSA config is set
    // see https://github.com/VictoriaMetrics/VictoriaMetrics/pull/10817#issuecomment-4258125403
    clear_env();
    let imds = ImdsRoundTripper {
        role_name: "test-role",
        security_credentials: r#"{
			"AccessKeyId": "IMDSACCESSKEYID",
			"SecretAccessKey": "IMDSSECRETACCESSKEY",
			"Token": "IMDSTOKEN",
			"Expiration": "2026-01-01T00:00:00Z"
		}"#,
    };
    let config = Config { client: Client::new(Arc::new(imds)), ..Config::default() };
    let creds = config.fresh_credentials().unwrap();
    assert_eq!(creds.access_key_id, "IMDSACCESSKEYID");
    assert_eq!(creds.secret_access_key, "IMDSSECRETACCESSKEY");
    assert_eq!(creds.token, "IMDSTOKEN");
}

struct StatusRoundTripper {
    status: u16,
}

impl RoundTripper for StatusRoundTripper {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        if self.status == 0 {
            bail!("cannot connect to {}", request.url);
        }
        Ok(Response::new(self.status, "S3CRET_BODY"))
    }
}

fn ec2_error(status: u16) -> String {
    let config = Config {
        ec2_endpoint: "http://user:hunter2@ec2endpoint/".to_owned(),
        default_access_key: "ak".to_owned(),
        default_secret_key: "sk".to_owned(),
        client: Client::new(Arc::new(StatusRoundTripper { status })),
        ..Config::default()
    };
    format!("{:#}", config.get_ec2_api_response("DescribeAvailabilityZones", "", "").unwrap_err())
}

#[test]
fn ec2_errors_hide_the_body_and_the_endpoint_credentials() {
    for status in [0, 500] {
        let err = ec2_error(status);
        assert!(!err.contains("hunter2") && !err.contains("S3CRET_BODY"), "{err}");
    }
    assert!(ec2_error(500).contains("response body: 11 bytes"));
}

#[test]
fn ec2_errors_of_an_unparsable_endpoint_hide_its_credentials() {
    let config = Config {
        ec2_endpoint: "http://user:hunter2@bad host/".to_owned(),
        default_access_key: "ak".to_owned(),
        default_secret_key: "sk".to_owned(),
        client: fake_client(&[]),
        ..Config::default()
    };
    let err = format!("{:#}", config.get_ec2_api_response("DescribeAvailabilityZones", "", "").unwrap_err());
    assert!(!err.contains("hunter2"), "{err}");
}

struct BodyRoundTripper(u16, &'static str);

impl RoundTripper for BodyRoundTripper {
    fn round_trip(&self, _: &Request) -> Result<Response> {
        Ok(Response::new(self.0, self.1))
    }
}

#[test]
fn ec2_errors_keep_a_plain_error_code() {
    for (body, code) in [
        (
            "<Response><Errors><Error><Code>AuthFailure</Code><Message>S3CRET</Message></Error></Errors></Response>",
            Some("AuthFailure"),
        ),
        ("<ErrorResponse><Error><Code>Client.Unsupported</Code></Error></ErrorResponse>", Some("Client.Unsupported")),
        ("<ErrorResponse><Error><Code>S3CRET and more</Code></Error></ErrorResponse>", None),
    ] {
        let config = Config {
            ec2_endpoint: "http://ec2endpoint/".to_owned(),
            default_access_key: "ak".to_owned(),
            default_secret_key: "sk".to_owned(),
            client: Client::new(Arc::new(BodyRoundTripper(403, body))),
            ..Config::default()
        };
        let err = format!("{:#}", config.get_ec2_api_response("DescribeInstances", "", "").unwrap_err());
        assert!(!err.contains("S3CRET"), "{err}");
        match code {
            Some(code) => assert!(err.ends_with(&format!("bytes, error code: {code}")), "{err}"),
            None => assert!(err.ends_with("bytes"), "{err}"),
        }
    }
}

struct NoRoleCredentialsRoundTripper;

impl RoundTripper for NoRoleCredentialsRoundTripper {
    fn round_trip(&self, request: &Request) -> Result<Response> {
        Ok(match request.url.path.as_str() {
            path if path.ends_with("/api/token") => Response::new(200, "fake-imds-token"),
            path if path.ends_with("/security-credentials/") => Response::new(200, "test-role"),
            _ => Response::new(404, "S3CRET"),
        })
    }
}

#[test]
fn instance_role_errors_name_the_role() {
    clear_env();
    let config = Config { client: Client::new(Arc::new(NoRoleCredentialsRoundTripper)), ..Config::default() };
    let err = format!("{:#}", config.fresh_credentials().unwrap_err());
    assert!(err.contains("instanceRoleName \"test-role\"") && !err.contains("S3CRET"), "{err}");
}

#[test]
fn debug_output_hides_secrets() {
    let creds = Credentials {
        access_key_id: "id".into(),
        secret_access_key: "S3CRET1".into(),
        token: "S3CRET2".into(),
        expiration: None,
    };
    let options = ConfigOptions {
        ec2_endpoint: "http://u:S3CRET3@h".into(),
        sts_endpoint: "http://u:S3CRET4@h".into(),
        secret_key: "S3CRET5".into(),
        ..ConfigOptions::default()
    };
    let out = format!("{creds:?} {options:?}");
    assert!(!out.contains("S3CRET"), "{out}");
}
