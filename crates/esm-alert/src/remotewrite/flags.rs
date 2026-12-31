//! The flags of `app/vmalert/remotewrite`.
use std::time::Duration;

use esm_runtime::cgroup;

use crate::flags::flag_var;

flag_var!(pub(super) ADDR: String, "remoteWrite.url", String::new(),
    "Optional URL to persist alerts state and recording rules results in form of timeseries. It must support either VictoriaMetrics remote write protocol or Prometheus remote_write protocol. Supports address in the form of IP address with a port (e.g., http://127.0.0.1:8428) or DNS SRV record. For example, if -remoteWrite.url=http://127.0.0.1:8428 is specified, then the alerts state will be written to http://127.0.0.1:8428/api/v1/write . See also -remoteWrite.disablePathAppend, '-remoteWrite.showURL'.");
flag_var!(pub(super) SHOW_REMOTE_WRITE_URL: bool, "remoteWrite.showURL", false,
    "Whether to show -remoteWrite.url in the exported metrics. It is hidden by default, since it can contain sensitive info such as auth key");
flag_var!(pub(super) HEADERS: String, "remoteWrite.headers", String::new(),
    "Optional HTTP headers to send with each request to the corresponding -remoteWrite.url. For example, -remoteWrite.headers='My-Auth:foobar' would send 'My-Auth: foobar' HTTP header with every request to the corresponding -remoteWrite.url. Multiple headers must be delimited by '^^': -remoteWrite.headers='header1:value1^^header2:value2'");
flag_var!(pub(super) BASIC_AUTH_USERNAME: String, "remoteWrite.basicAuth.username", String::new(),
    "Optional basic auth username for -remoteWrite.url");
flag_var!(pub(super) BASIC_AUTH_USERNAME_FILE: String, "remoteWrite.basicAuth.usernameFile", String::new(),
    "Optional path to basic auth username to use for -remoteWrite.url");
flag_var!(pub(super) BASIC_AUTH_PASSWORD: String, "remoteWrite.basicAuth.password", String::new(),
    "Optional basic auth password for -remoteWrite.url");
flag_var!(pub(super) BASIC_AUTH_PASSWORD_FILE: String, "remoteWrite.basicAuth.passwordFile", String::new(),
    "Optional path to basic auth password to use for -remoteWrite.url");
flag_var!(pub(super) BEARER_TOKEN: String, "remoteWrite.bearerToken", String::new(),
    "Optional bearer auth token to use for -remoteWrite.url.");
flag_var!(pub(super) BEARER_TOKEN_FILE: String, "remoteWrite.bearerTokenFile", String::new(),
    "Optional path to bearer token file to use for -remoteWrite.url.");
flag_var!(pub(super) IDLE_CONNECTION_TIMEOUT: Duration, "remoteWrite.idleConnTimeout", Duration::from_secs(50),
    "Defines a duration for idle (keep-alive connections) to exist. Consider settings this value less to the value of \"-http.idleConnTimeout\". It must prevent possible \"write: broken pipe\" and \"read: connection reset by peer\" errors.");
flag_var!(pub(super) MAX_IDLE_CONNECTIONS: i64, "remoteWrite.maxIdleConnections", 100,
    "Defines the number of idle (keep-alive connections) to -remoteWrite.url for the esmalert-tool debug writer, which sends every series in a separate request. Too low a value may result in a high number of sockets in TIME_WAIT state.");
flag_var!(pub(super) MAX_QUEUE_SIZE: i64, "remoteWrite.maxQueueSize", 100_000,
    "Defines the max number of pending datapoints to remote write endpoint");
flag_var!(pub(super) MAX_BATCH_SIZE: i64, "remoteWrite.maxBatchSize", 10_000,
    "Defines max number of timeseries to be flushed at once");
flag_var!(pub(super) CONCURRENCY: i64, "remoteWrite.concurrency", cgroup::available_cpus() as i64 * 2,
    "Defines number of writers for concurrent writing into remote write endpoint. Default value depends on the number of available CPU cores.", hint = "2x CPU cores");
flag_var!(pub(super) FLUSH_INTERVAL: Duration, "remoteWrite.flushInterval", Duration::from_secs(2),
    "Defines interval of flushes to remote write endpoint");
flag_var!(pub(super) TLS_INSECURE_SKIP_VERIFY: bool, "remoteWrite.tlsInsecureSkipVerify", false,
    "Whether to skip tls verification when connecting to -remoteWrite.url");
flag_var!(pub(super) TLS_CERT_FILE: String, "remoteWrite.tlsCertFile", String::new(),
    "Optional path to client-side TLS certificate file to use when connecting to -remoteWrite.url");
flag_var!(pub(super) TLS_KEY_FILE: String, "remoteWrite.tlsKeyFile", String::new(),
    "Optional path to client-side TLS certificate key to use when connecting to -remoteWrite.url");
flag_var!(pub(super) TLS_CA_FILE: String, "remoteWrite.tlsCAFile", String::new(),
    "Optional path to TLS CA file to use for verifying connections to -remoteWrite.url. By default, system CA is used");
flag_var!(pub(super) TLS_SERVER_NAME: String, "remoteWrite.tlsServerName", String::new(),
    "Optional TLS server name to use for connections to -remoteWrite.url. By default, the server name from -remoteWrite.url is used");
flag_var!(pub(super) OAUTH2_CLIENT_ID: String, "remoteWrite.oauth2.clientID", String::new(),
    "Optional OAuth2 clientID to use for -remoteWrite.url");
flag_var!(pub(super) OAUTH2_CLIENT_SECRET: String, "remoteWrite.oauth2.clientSecret", String::new(),
    "Optional OAuth2 clientSecret to use for -remoteWrite.url");
flag_var!(pub(super) OAUTH2_CLIENT_SECRET_FILE: String, "remoteWrite.oauth2.clientSecretFile", String::new(),
    "Optional OAuth2 clientSecretFile to use for -remoteWrite.url");
flag_var!(pub(super) OAUTH2_ENDPOINT_PARAMS: String, "remoteWrite.oauth2.endpointParams", String::new(),
    "Optional OAuth2 endpoint parameters to use for -remoteWrite.url . The endpoint parameters must be set in JSON format: {\"param1\":\"value1\",...,\"paramN\":\"valueN\"}");
flag_var!(pub(super) OAUTH2_TOKEN_URL: String, "remoteWrite.oauth2.tokenUrl", String::new(),
    "Optional OAuth2 tokenURL to use for -notifier.url.");
flag_var!(pub(super) OAUTH2_SCOPES: String, "remoteWrite.oauth2.scopes", String::new(),
    "Optional OAuth2 scopes to use for -notifier.url. Scopes must be delimited by ';'.");
flag_var!(pub(super) DISABLE_PATH_APPEND: bool, "remoteWrite.disablePathAppend", false,
    "Whether to disable automatic appending of '/api/v1/write' path to the configured -remoteWrite.url.");
flag_var!(pub(super) SEND_TIMEOUT: Duration, "remoteWrite.sendTimeout", Duration::from_secs(30),
    "Timeout for sending data to the configured -remoteWrite.url.");
flag_var!(pub(super) RETRY_MIN_INTERVAL: Duration, "remoteWrite.retryMinInterval", Duration::from_secs(1),
    "The minimum delay between retry attempts. Every next retry attempt will double the delay to prevent hammering of remote database. See also -remoteWrite.retryMaxTime");
flag_var!(pub(super) RETRY_MAX_TIME: Duration, "remoteWrite.retryMaxTime", Duration::from_secs(30),
    "The max time spent on retry attempts for the failed remote-write request. Change this value if it is expected for remoteWrite.url to be unreachable for more than -remoteWrite.retryMaxTime. See also -remoteWrite.retryMinInterval");
