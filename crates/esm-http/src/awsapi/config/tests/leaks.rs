//! Credential responses and tokens must not show up in error texts.
use super::*;

struct Fake(u16, &'static str);

impl RoundTripper for Fake {
    fn round_trip(&self, _: &Request) -> Result<Response> {
        if self.0 == 0 {
            bail!("connection refused");
        }
        Ok(Response::new(self.0, self.1))
    }
}

fn assert_clean(err: anyhow::Error) {
    let text = format!("{err:#}");
    assert!(!text.contains("hunter2"), "secret leaked: {text}");
}

#[test]
fn aws_credential_errors_do_not_echo_responses() {
    for data in ["{\"SecretAccessKey\":\"hunter2\"", "<a>hunter2</b>", "<a>&hunter2;</a>"] {
        assert_clean(parse_metadata_security_credentials(data.as_bytes()).unwrap_err());
        assert_clean(parse_arn_credentials(data.as_bytes(), "AssumeRole").unwrap_err());
    }
    for (status, body) in [(0, ""), (403, "hunter2"), (200, "<hunter2")] {
        let config = Config {
            client: Client::new(Arc::new(Fake(status, body))),
            sts_endpoint: "http://sts/".to_owned(),
            ..Config::default()
        };
        assert_clean(config.web_identity_credentials("hunter2", "role").unwrap_err());
    }
}
