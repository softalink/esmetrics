//! The credentials and TLS settings of `client.go`.
use anyhow::{Context, Result, anyhow};
use esm_http::awsapi;
use esm_http::promauth::{BasicAuthConfig, Config, OAuth2Config, Options, Secret, TlsConfig};
use esm_runtime::flag;
use esm_runtime::flagutil::{ArrayBool, ArrayString, Flag, parse_json_map};

flag!(TLS_INSECURE_SKIP_VERIFY: ArrayBool, "remoteWrite.tlsInsecureSkipVerify", ArrayBool::default(),
    "Whether to skip tls verification when connecting to the corresponding -remoteWrite.url");
flag!(TLS_CERT_FILE: ArrayString, "remoteWrite.tlsCertFile", ArrayString::default(),
    "Optional path to client-side TLS certificate file to use when connecting to the corresponding -remoteWrite.url");
flag!(TLS_KEY_FILE: ArrayString, "remoteWrite.tlsKeyFile", ArrayString::default(),
    "Optional path to client-side TLS certificate key to use when connecting to the corresponding -remoteWrite.url");
flag!(TLS_CA_FILE: ArrayString, "remoteWrite.tlsCAFile", ArrayString::default(),
    "Optional path to TLS CA file to use for verifying connections to the corresponding -remoteWrite.url. By default, system CA is used");
flag!(TLS_SERVER_NAME: ArrayString, "remoteWrite.tlsServerName", ArrayString::default(),
    "Optional TLS server name to use for connections to the corresponding -remoteWrite.url. By default, the server name from -remoteWrite.url is used");
flag!(HEADERS: ArrayString, "remoteWrite.headers", ArrayString::default(),
    "Optional HTTP headers to send with each request to the corresponding -remoteWrite.url. For example, -remoteWrite.headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding -remoteWrite.url. Multiple headers must be delimited by '^^': -remoteWrite.headers='header1:value1^^header2:value2'");
flag!(BASIC_AUTH_USERNAME: ArrayString, "remoteWrite.basicAuth.username", ArrayString::default(),
    "Optional basic auth username to use for the corresponding -remoteWrite.url");
flag!(BASIC_AUTH_USERNAME_FILE: ArrayString, "remoteWrite.basicAuth.usernameFile", ArrayString::default(),
    "Optional path to basic auth username to use for the corresponding -remoteWrite.url. The file is re-read every second");
flag!(BASIC_AUTH_PASSWORD: ArrayString, "remoteWrite.basicAuth.password", ArrayString::default(),
    "Optional basic auth password to use for the corresponding -remoteWrite.url");
flag!(BASIC_AUTH_PASSWORD_FILE: ArrayString, "remoteWrite.basicAuth.passwordFile", ArrayString::default(),
    "Optional path to basic auth password to use for the corresponding -remoteWrite.url. The file is re-read every second");
flag!(BEARER_TOKEN: ArrayString, "remoteWrite.bearerToken", ArrayString::default(),
    "Optional bearer auth token to use for the corresponding -remoteWrite.url");
flag!(BEARER_TOKEN_FILE: ArrayString, "remoteWrite.bearerTokenFile", ArrayString::default(),
    "Optional path to bearer token file to use for the corresponding -remoteWrite.url. The token is re-read from the file every second");
flag!(OAUTH2_CLIENT_ID: ArrayString, "remoteWrite.oauth2.clientID", ArrayString::default(),
    "Optional OAuth2 clientID to use for the corresponding -remoteWrite.url");
flag!(OAUTH2_CLIENT_SECRET: ArrayString, "remoteWrite.oauth2.clientSecret", ArrayString::default(),
    "Optional OAuth2 clientSecret to use for the corresponding -remoteWrite.url");
flag!(OAUTH2_CLIENT_SECRET_FILE: ArrayString, "remoteWrite.oauth2.clientSecretFile", ArrayString::default(),
    "Optional OAuth2 clientSecretFile to use for the corresponding -remoteWrite.url");
flag!(OAUTH2_ENDPOINT_PARAMS: ArrayString, "remoteWrite.oauth2.endpointParams", ArrayString::default(),
    "Optional OAuth2 endpoint parameters to use for the corresponding -remoteWrite.url . The endpoint parameters must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}");
flag!(OAUTH2_TOKEN_URL: ArrayString, "remoteWrite.oauth2.tokenUrl", ArrayString::default(),
    "Optional OAuth2 tokenURL to use for the corresponding -remoteWrite.url");
flag!(OAUTH2_SCOPES: ArrayString, "remoteWrite.oauth2.scopes", ArrayString::default(),
    "Optional OAuth2 scopes to use for the corresponding -remoteWrite.url. Scopes must be delimited by ';'");
flag!(AWS_USE_SIGV4: ArrayBool, "remoteWrite.aws.useSigv4", ArrayBool::default(),
    "Enables SigV4 request signing for the corresponding -remoteWrite.url. It is expected that other -remoteWrite.aws.* command-line flags are set if sigv4 request signing is enabled");
flag!(AWS_EC2_ENDPOINT: ArrayString, "remoteWrite.aws.ec2Endpoint", ArrayString::default(),
    "Optional AWS EC2 API endpoint to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set");
flag!(AWS_STS_ENDPOINT: ArrayString, "remoteWrite.aws.stsEndpoint", ArrayString::default(),
    "Optional AWS STS API endpoint to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set");
flag!(AWS_REGION: ArrayString, "remoteWrite.aws.region", ArrayString::default(),
    "Optional AWS region to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set");
flag!(AWS_ROLE_ARN: ArrayString, "remoteWrite.aws.roleARN", ArrayString::default(),
    "Optional AWS roleARN to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set");
flag!(AWS_ACCESS_KEY: ArrayString, "remoteWrite.aws.accessKey", ArrayString::default(),
    "Optional AWS AccessKey to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set");
flag!(AWS_SERVICE: ArrayString, "remoteWrite.aws.service", ArrayString::default(),
    "Optional AWS Service to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set. Defaults to \"aps\"");
flag!(AWS_SECRET_KEY: ArrayString, "remoteWrite.aws.secretKey", ArrayString::default(),
    "Optional AWS SecretKey to use for the corresponding -remoteWrite.url if -remoteWrite.aws.useSigv4 is set");

fn arg(flag: &Flag<ArrayString>, idx: usize) -> String {
    flag.get().get_optional_arg(idx).to_owned()
}

fn secret(value: String) -> Option<Secret> {
    (!value.is_empty()).then_some(Secret(value))
}

fn oauth2_config(idx: usize) -> Result<Option<OAuth2Config>> {
    let client_secret = arg(&OAUTH2_CLIENT_SECRET, idx);
    let client_secret_file = arg(&OAUTH2_CLIENT_SECRET_FILE, idx);
    if client_secret.is_empty() && client_secret_file.is_empty() {
        return Ok(None);
    }
    // The error of the parser may quote the values, which may be secret.
    let endpoint_params = parse_json_map(&arg(&OAUTH2_ENDPOINT_PARAMS, idx)).map_err(|e| {
        anyhow!(
            "cannot parse JSON for -remoteWrite.oauth2.endpointParams: {:?} error at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        )
    })?;
    Ok(Some(OAuth2Config {
        client_id: arg(&OAUTH2_CLIENT_ID, idx),
        client_secret: secret(client_secret),
        client_secret_file,
        endpoint_params: endpoint_params.unwrap_or_default(),
        token_url: arg(&OAUTH2_TOKEN_URL, idx),
        scopes: arg(&OAUTH2_SCOPES, idx).split(';').map(str::to_owned).collect(),
        ..OAuth2Config::default()
    }))
}

/// The credentials for the `-remoteWrite.url` at `idx`.
pub(super) fn get_auth_config(idx: usize) -> Result<Config> {
    let headers = arg(&HEADERS, idx);
    let basic_auth = BasicAuthConfig {
        username: arg(&BASIC_AUTH_USERNAME, idx),
        username_file: arg(&BASIC_AUTH_USERNAME_FILE, idx),
        password: secret(arg(&BASIC_AUTH_PASSWORD, idx)),
        password_file: arg(&BASIC_AUTH_PASSWORD_FILE, idx),
    };
    let has_basic_auth = basic_auth.password.is_some()
        || [&basic_auth.username, &basic_auth.username_file, &basic_auth.password_file].iter().any(|s| !s.is_empty());
    let options = Options {
        basic_auth: has_basic_auth.then_some(basic_auth),
        bearer_token: arg(&BEARER_TOKEN, idx),
        bearer_token_file: arg(&BEARER_TOKEN_FILE, idx),
        oauth2: oauth2_config(idx)?,
        tls_config: Some(TlsConfig {
            ca_file: arg(&TLS_CA_FILE, idx),
            cert_file: arg(&TLS_CERT_FILE, idx),
            key_file: arg(&TLS_KEY_FILE, idx),
            server_name: arg(&TLS_SERVER_NAME, idx),
            insecure_skip_verify: TLS_INSECURE_SKIP_VERIFY.get().get_optional_arg(idx),
            ..TlsConfig::default()
        }),
        headers: if headers.is_empty() { Vec::new() } else { headers.split("^^").map(str::to_owned).collect() },
        ..Options::default()
    };
    options.new_config().with_context(|| format!("cannot populate auth config for remoteWrite idx: {idx}, err"))
}

/// The settings for signing the requests to the `-remoteWrite.url` at `idx`, if this is enabled.
pub(super) fn get_aws_api_config(idx: usize) -> Result<Option<awsapi::Config>> {
    if !AWS_USE_SIGV4.get().get_optional_arg(idx) {
        return Ok(None);
    }
    let config = awsapi::Config::new(awsapi::ConfigOptions {
        ec2_endpoint: arg(&AWS_EC2_ENDPOINT, idx),
        sts_endpoint: arg(&AWS_STS_ENDPOINT, idx),
        region: arg(&AWS_REGION, idx),
        role_arn: arg(&AWS_ROLE_ARN, idx),
        access_key: arg(&AWS_ACCESS_KEY, idx),
        secret_key: arg(&AWS_SECRET_KEY, idx),
        service: arg(&AWS_SERVICE, idx),
        ..awsapi::ConfigOptions::default()
    })?;
    Ok(Some(config))
}
