//! The flags of `app/vmalert/notifier`.
use std::time::Duration;

use esm_runtime::flagutil::{ArrayBool, ArrayDuration, ArrayString};

use crate::flags::flag_var;

flag_var!(pub(super) CONFIG_PATH: String, "notifier.config", String::new(),
    "Path to configuration file for notifiers");
flag_var!(pub(super) SUPPRESS_DUPLICATE_TARGET_ERRORS: bool, "notifier.suppressDuplicateTargetErrors", false,
    "Whether to suppress 'duplicate target' errors during discovery");
flag_var!(pub(super) SANITIZE_LABEL_NAMES: bool, "notifier.sanitizeLabelNames", true,
    "Whether to replace characters outside [a-zA-Z0-9_:] in alert label names with underscores before sending alerts to notifiers. Set it to false only if all notifiers support UTF-8 label names, e.g. Alertmanager >= v0.27.0 not running in classic-mode.");
flag_var!(pub(super) ADDRS: ArrayString, "notifier.url", ArrayString::default(),
    "Prometheus Alertmanager URL, e.g. http://127.0.0.1:9093. List all Alertmanager URLs if it runs in the cluster mode to ensure high availability.");
flag_var!(pub(super) SHOW_NOTIFIER_URL: bool, "notifier.showURL", false,
    "Whether to avoid stripping sensitive information such as passwords from URL in log messages or UI for -notifier.url. It is hidden by default, since it can contain sensitive info such as auth key");
flag_var!(pub(super) BLACK_HOLE: bool, "notifier.blackhole", false,
    "Whether to blackhole alerting notifications. Enable this flag if you want esmalert to evaluate alerting rules without sending any notifications to external receivers (eg. alertmanager). -notifier.url, -notifier.config and -notifier.blackhole are mutually exclusive.");
flag_var!(pub(super) HEADERS: ArrayString, "notifier.headers", ArrayString::default(),
    "Optional HTTP headers to send with each request to the corresponding -notifier.url. For example, -remoteWrite.headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding -notifier.url. Multiple headers must be delimited by '^^': -notifier.headers='header1:value1^^header2:value2,header3:value3'");
flag_var!(pub(super) BASIC_AUTH_USERNAME: ArrayString, "notifier.basicAuth.username", ArrayString::default(),
    "Optional basic auth username for -notifier.url");
flag_var!(pub(super) BASIC_AUTH_USERNAME_FILE: ArrayString, "notifier.basicAuth.usernameFile", ArrayString::default(),
    "Optional path to basic auth username file for -notifier.url");
flag_var!(pub(super) BASIC_AUTH_PASSWORD: ArrayString, "notifier.basicAuth.password", ArrayString::default(),
    "Optional basic auth password for -notifier.url");
flag_var!(pub(super) BASIC_AUTH_PASSWORD_FILE: ArrayString, "notifier.basicAuth.passwordFile", ArrayString::default(),
    "Optional path to basic auth password file for -notifier.url");
flag_var!(pub(super) BEARER_TOKEN: ArrayString, "notifier.bearerToken", ArrayString::default(),
    "Optional bearer token for -notifier.url");
flag_var!(pub(super) BEARER_TOKEN_FILE: ArrayString, "notifier.bearerTokenFile", ArrayString::default(),
    "Optional path to bearer token file for -notifier.url");
flag_var!(pub(super) TLS_INSECURE_SKIP_VERIFY: ArrayBool, "notifier.tlsInsecureSkipVerify", ArrayBool::default(),
    "Whether to skip tls verification when connecting to -notifier.url");
flag_var!(pub(super) TLS_CERT_FILE: ArrayString, "notifier.tlsCertFile", ArrayString::default(),
    "Optional path to client-side TLS certificate file to use when connecting to -notifier.url");
flag_var!(pub(super) TLS_KEY_FILE: ArrayString, "notifier.tlsKeyFile", ArrayString::default(),
    "Optional path to client-side TLS certificate key to use when connecting to -notifier.url");
flag_var!(pub(super) TLS_CA_FILE: ArrayString, "notifier.tlsCAFile", ArrayString::default(),
    "Optional path to TLS CA file to use for verifying connections to -notifier.url. By default, system CA is used");
flag_var!(pub(super) TLS_SERVER_NAME: ArrayString, "notifier.tlsServerName", ArrayString::default(),
    "Optional TLS server name to use for connections to -notifier.url. By default, the server name from -notifier.url is used");
flag_var!(pub(super) OAUTH2_CLIENT_ID: ArrayString, "notifier.oauth2.clientID", ArrayString::default(),
    "Optional OAuth2 clientID to use for -notifier.url. If multiple args are set, then they are applied independently for the corresponding -notifier.url");
flag_var!(pub(super) OAUTH2_CLIENT_SECRET: ArrayString, "notifier.oauth2.clientSecret", ArrayString::default(),
    "Optional OAuth2 clientSecret to use for -notifier.url. If multiple args are set, then they are applied independently for the corresponding -notifier.url");
flag_var!(pub(super) OAUTH2_CLIENT_SECRET_FILE: ArrayString, "notifier.oauth2.clientSecretFile", ArrayString::default(),
    "Optional OAuth2 clientSecretFile to use for -notifier.url. If multiple args are set, then they are applied independently for the corresponding -notifier.url");
flag_var!(pub(super) OAUTH2_ENDPOINT_PARAMS: ArrayString, "notifier.oauth2.endpointParams", ArrayString::default(),
    "Optional OAuth2 endpoint parameters to use for the corresponding -notifier.url . The endpoint parameters must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}");
flag_var!(pub(super) OAUTH2_TOKEN_URL: ArrayString, "notifier.oauth2.tokenUrl", ArrayString::default(),
    "Optional OAuth2 tokenURL to use for -notifier.url. If multiple args are set, then they are applied independently for the corresponding -notifier.url");
flag_var!(pub(super) OAUTH2_SCOPES: ArrayString, "notifier.oauth2.scopes", ArrayString::default(),
    "Optional OAuth2 scopes to use for -notifier.url. Scopes must be delimited by ';'. If multiple args are set, then they are applied independently for the corresponding -notifier.url");
flag_var!(pub(super) SEND_TIMEOUT: ArrayDuration, "notifier.sendTimeout", ArrayDuration::new(Duration::from_secs(10)),
    "Timeout when sending alerts to the corresponding -notifier.url");
