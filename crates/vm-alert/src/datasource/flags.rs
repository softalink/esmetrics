//! The flags of `app/vmalert/datasource`.
use std::time::Duration;

use crate::flags::flag_var;

flag_var!(pub(super) ADDR: String, "datasource.url", String::new(),
    "Datasource compatible with Prometheus HTTP API. It can be single node VictoriaMetrics or vmselect endpoint. Required parameter. Supports address in the form of IP address with a port (e.g., http://127.0.0.1:8428) or DNS SRV record. See also -remoteRead.disablePathAppend and -datasource.showURL");
flag_var!(pub(super) APPEND_TYPE_PREFIX: bool, "datasource.appendTypePrefix", false,
    "Whether to add type prefix to -datasource.url based on the query type. Set to true if sending different query types to the vmselect URL.");
flag_var!(pub(super) SHOW_DATASOURCE_URL: bool, "datasource.showURL", false,
    "Whether to avoid stripping sensitive information such as auth headers or passwords from URLs in log messages or UI and exported metrics. It is hidden by default, since it can contain sensitive info such as auth key");
flag_var!(pub(super) HEADERS: String, "datasource.headers", String::new(),
    "Optional HTTP extraHeaders to send with each request to the corresponding -datasource.url. For example, -datasource.headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding -datasource.url. Multiple headers must be delimited by '^^': -datasource.headers='header1:value1^^header2:value2'");
flag_var!(pub(super) BASIC_AUTH_USERNAME: String, "datasource.basicAuth.username", String::new(),
    "Optional basic auth username for -datasource.url");
flag_var!(pub(super) BASIC_AUTH_USERNAME_FILE: String, "datasource.basicAuth.usernameFile", String::new(),
    "Optional path to basic auth username to use for -datasource.url");
flag_var!(pub(super) BASIC_AUTH_PASSWORD: String, "datasource.basicAuth.password", String::new(),
    "Optional basic auth password for -datasource.url");
flag_var!(pub(super) BASIC_AUTH_PASSWORD_FILE: String, "datasource.basicAuth.passwordFile", String::new(),
    "Optional path to basic auth password to use for -datasource.url");
flag_var!(pub(super) BEARER_TOKEN: String, "datasource.bearerToken", String::new(),
    "Optional bearer auth token to use for -datasource.url.");
flag_var!(pub(super) BEARER_TOKEN_FILE: String, "datasource.bearerTokenFile", String::new(),
    "Optional path to bearer token file to use for -datasource.url.");
flag_var!(pub(super) TLS_INSECURE_SKIP_VERIFY: bool, "datasource.tlsInsecureSkipVerify", false,
    "Whether to skip tls verification when connecting to -datasource.url");
flag_var!(pub(super) TLS_CERT_FILE: String, "datasource.tlsCertFile", String::new(),
    "Optional path to client-side TLS certificate file to use when connecting to -datasource.url");
flag_var!(pub(super) TLS_KEY_FILE: String, "datasource.tlsKeyFile", String::new(),
    "Optional path to client-side TLS certificate key to use when connecting to -datasource.url");
flag_var!(pub(super) TLS_CA_FILE: String, "datasource.tlsCAFile", String::new(),
    "Optional path to TLS CA file to use for verifying connections to -datasource.url. By default, system CA is used");
flag_var!(pub(super) TLS_SERVER_NAME: String, "datasource.tlsServerName", String::new(),
    "Optional TLS server name to use for connections to -datasource.url. By default, the server name from -datasource.url is used");
flag_var!(pub(super) OAUTH2_CLIENT_ID: String, "datasource.oauth2.clientID", String::new(),
    "Optional OAuth2 clientID to use for -datasource.url");
flag_var!(pub(super) OAUTH2_CLIENT_SECRET: String, "datasource.oauth2.clientSecret", String::new(),
    "Optional OAuth2 clientSecret to use for -datasource.url");
flag_var!(pub(super) OAUTH2_CLIENT_SECRET_FILE: String, "datasource.oauth2.clientSecretFile", String::new(),
    "Optional OAuth2 clientSecretFile to use for -datasource.url");
flag_var!(pub(super) OAUTH2_ENDPOINT_PARAMS: String, "datasource.oauth2.endpointParams", String::new(),
    "Optional OAuth2 endpoint parameters to use for -datasource.url . The endpoint parameters must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}");
flag_var!(pub(super) OAUTH2_TOKEN_URL: String, "datasource.oauth2.tokenUrl", String::new(),
    "Optional OAuth2 tokenURL to use for -datasource.url");
flag_var!(pub(super) OAUTH2_SCOPES: String, "datasource.oauth2.scopes", String::new(),
    "Optional OAuth2 scopes to use for -datasource.url. Scopes must be delimited by ';'");
flag_var!(pub(super) QUERY_STEP: Duration, "datasource.queryStep", Duration::from_secs(300),
    "How far a value can fallback to when evaluating queries to the configured -datasource.url and -remoteRead.url. Only valid for prometheus datasource. For example, if -datasource.queryStep=15s then param \"step\" with value \"15s\" will be added to every query. If set to 0, rule's evaluation interval will be used instead.");
flag_var!(pub(super) QUERY_TIMEOUT: Duration, "datasource.queryTimeout", Duration::ZERO,
    "Timeout for a single request to -datasource.url and -remoteRead.url. If set to 0, the evaluation interval of the rule's group is used for rule evaluation, and no timeout is applied in replay mode.");
flag_var!(pub(super) MAX_IDLE_CONNECTIONS: i64, "datasource.maxIdleConnections", 100,
    "Defines the number of idle (keep-alive connections) to each configured datasource. Consider setting this value equal to the value: groups_total * group.concurrency. Too low a value may result in a high number of sockets in TIME_WAIT state.");
flag_var!(pub(super) IDLE_CONNECTION_TIMEOUT: Duration, "datasource.idleConnTimeout", Duration::from_secs(50),
    "Defines a duration for idle (keep-alive connections) to exist. Consider setting this value less than \"-http.idleConnTimeout\". It must prevent possible \"write: broken pipe\" and \"read: connection reset by peer\" errors.");
flag_var!(pub(super) DISABLE_KEEP_ALIVE: bool, "datasource.disableKeepAlive", false,
    "Whether to disable long-lived connections to the datasource. If true, disables HTTP keep-alive and will only use the connection to the server for a single HTTP request.");
flag_var!(pub(super) ROUND_DIGITS: i64, "datasource.roundDigits", 0,
    "Adds \"round_digits\" GET param to datasource requests which limits the number of digits after the decimal point in response values. Only valid for VictoriaMetrics as the datasource.");
flag_var!(pub(super) DISABLE_PATH_APPEND: bool, "remoteRead.disablePathAppend", false,
    "Whether to disable automatic appending of '/api/v1/query' or '/select/logsql/stats_query' path to the configured -datasource.url and -remoteRead.url");
flag_var!(pub(super) DISABLE_STEP_PARAM: bool, "datasource.disableStepParam", false,
    "Whether to disable adding 'step' param in instant queries to the configured -datasource.url and -remoteRead.url. Only valid for prometheus datasource. This might be useful when using vmalert with datasources that do not support 'step' param for instant queries, like Google Managed Prometheus. It is not recommended to enable this flag if you use vmalert with VictoriaMetrics.");
