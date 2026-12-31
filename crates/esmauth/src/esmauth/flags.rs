//! The command-line flags of vmauth.
use std::time::Duration;

use esm_runtime::flag;
use esm_runtime::flagutil::{ArrayBool, ArrayInt, ArrayString, Bytes, Password};

flag!(pub(super) HTTP_LISTEN_ADDRS: ArrayString, "httpListenAddr", ArrayString::default(),
    "Address to listen for incoming http requests. By default, serves internal API and proxy requests. Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets. See also -httpInternalListenAddr");
flag!(pub(super) HTTP_INTERNAL_LISTEN_ADDR: ArrayString, "httpInternalListenAddr", ArrayString::default(),
    "Address to listen for incoming internal API http requests. Such as /health, /-/reload, /debug/pprof, etc. If flag is set, esmauth no longer serves internal API at -httpListenAddr. Use unix:/path/to/socket to listen on Unix domain socket. Note that -tls and -httpListenAddr.useProxyProtocol cannot be used with Unix sockets");
flag!(pub(super) USE_PROXY_PROTOCOL: ArrayBool, "httpListenAddr.useProxyProtocol", ArrayBool::default(),
    "Whether to use proxy protocol for connections accepted at the corresponding -httpListenAddr . See https://www.haproxy.org/download/1.8/doc/proxy-protocol.txt . With enabled proxy protocol http server cannot serve regular /metrics endpoint. Use -pushmetrics.url for metrics pushing");
flag!(pub(super) MAX_IDLE_CONNS_PER_BACKEND: i64, "maxIdleConnsPerBackend", 100,
    "The maximum number of idle connections esmauth can open per each backend host");
flag!(pub(super) IDLE_CONN_TIMEOUT: Duration, "idleConnTimeout", Duration::from_secs(50),
    "The timeout for HTTP keep-alive connections to backend services. It is recommended setting this value to values smaller than -http.idleConnTimeout set at backend services");
flag!(pub(super) RESPONSE_TIMEOUT: Duration, "responseTimeout", Duration::from_secs(5 * 60),
    "The timeout for receiving a response from backend");
flag!(pub(super) REQUEST_BUFFER_SIZE: Bytes, "requestBufferSize", Bytes::new(32 * 1024),
    "The size of the buffer for reading the request body before proxying the request to backends. This allows reducing the consumption of backend resources when processing requests from clients connected via slow networks. Set to 0 to disable request buffering. See https://docs.victoriametrics.com/victoriametrics/vmauth/#request-body-buffering");
flag!(pub(super) MAX_REQUEST_BODY_SIZE_TO_RETRY: Bytes, "maxRequestBodySizeToRetry", Bytes::new(16 * 1024),
    "The maximum request body size to buffer in memory for potential retries at other backends. Request bodies larger than this size cannot be retried if the backend fails. Zero or negative value disables retries. See also -requestBufferSize");
flag!(pub(super) MAX_CONCURRENT_REQUESTS: i64, "maxConcurrentRequests", 1000,
    "The maximum number of concurrent requests esmauth can process simultaneously. Requests exceeding this limit are queued for up to -maxQueueDuration and then rejected with '429 Too Many Requests' http status code if the limit is still reached. This protects esmauth itself from overloading and out-of-memory (OOM) failures. See also -maxConcurrentPerUserRequests and https://docs.victoriametrics.com/victoriametrics/vmauth/#concurrency-limiting");
flag!(pub(super) MAX_CONCURRENT_PER_USER_REQUESTS: i64, "maxConcurrentPerUserRequests", 100,
    "The maximum number of concurrent requests esmauth can process per each configured user. Requests exceeding this limit are queued for up to -maxQueueDuration and then rejected with '429 Too Many Requests' http status code if the limit is still reached. This provides fairness and isolation between users, preventing a single user from consuming all the available resources. It works in conjunction with -maxConcurrentRequests, which sets the global limit across all users. This default can be overridden for individual users via max_concurrent_requests option in per-user config. See https://docs.victoriametrics.com/victoriametrics/vmauth/#concurrency-limiting");
flag!(pub(super) MAX_QUEUE_DURATION: Duration, "maxQueueDuration", Duration::from_secs(10),
    "The maximum duration to wait before rejecting incoming requests if concurrency limit specified via -maxConcurrentRequests or -maxConcurrentPerUserRequests command-line flags is reached. Requests are rejected with '429 Too Many Requests' http status code if the limit is still reached after the -maxQueueDuration duration. This allows graceful handling of short spikes in concurrent requests. See https://docs.victoriametrics.com/victoriametrics/vmauth/#concurrency-limiting");
flag!(pub(super) RELOAD_AUTH_KEY: Password, "reloadAuthKey", Password::new("reloadAuthKey"),
    "Auth key for /-/reload http endpoint. It must be passed via authKey query arg. It overrides -httpAuth.*");
flag!(pub(super) LOG_INVALID_AUTH_TOKENS: bool, "logInvalidAuthTokens", false,
    r#"Whether to log requests with invalid auth tokens. Such requests are always counted at vmauth_http_request_errors_total{reason="invalid_auth_token"} metric, which is exposed at /metrics page"#);
flag!(pub(super) FAIL_TIMEOUT: Duration, "failTimeout", Duration::from_secs(3),
    "Sets a delay period for load balancing to skip a malfunctioning backend");
flag!(pub(super) BACKEND_TLS_INSECURE_SKIP_VERIFY: bool, "backend.tlsInsecureSkipVerify", false,
    "Whether to skip TLS verification when connecting to backends over HTTPS. See https://docs.victoriametrics.com/victoriametrics/vmauth/#backend-tls-setup");
flag!(pub(super) BACKEND_TLS_CA_FILE: String, "backend.TLSCAFile", String::new(),
    "Optional path to TLS root CA file, which is used for TLS verification when connecting to backends over HTTPS. See https://docs.victoriametrics.com/victoriametrics/vmauth/#backend-tls-setup");
flag!(pub(super) BACKEND_TLS_CERT_FILE: String, "backend.TLSCertFile", String::new(),
    "Optional path to TLS client certificate file, which must be sent to HTTPS backend. See https://docs.victoriametrics.com/victoriametrics/vmauth/#backend-tls-setup");
flag!(pub(super) BACKEND_TLS_KEY_FILE: String, "backend.TLSKeyFile", String::new(),
    "Optional path to TLS client key file, which must be sent to HTTPS backend. See https://docs.victoriametrics.com/victoriametrics/vmauth/#backend-tls-setup");
flag!(pub(super) BACKEND_TLS_SERVER_NAME: String, "backend.TLSServerName", String::new(),
    "Optional TLS ServerName, which must be sent to HTTPS backend. See https://docs.victoriametrics.com/victoriametrics/vmauth/#backend-tls-setup");
flag!(pub(super) DRY_RUN: bool, "dryRun", false,
    "Whether to check only config files without running esmauth. The auth configuration file is validated. The -auth.config flag must be specified.");
flag!(pub(super) REMOVE_XFF_HEADER: bool, "removeXFFHTTPHeaderValue", false,
    "Whether to remove the X-Forwarded-For HTTP header value from client requests before forwarding them to the backend. Recommended when esmauth is exposed to the internet.");
flag!(pub(super) AUTH_CONFIG_PATH: String, "auth.config", String::new(),
    "Path to auth config. It can point either to local file or to http url. See https://docs.victoriametrics.com/victoriametrics/vmauth/ for details on the format of this auth config");
flag!(pub(super) CONFIG_CHECK_INTERVAL: Duration, "configCheckInterval", Duration::ZERO,
    "interval for config file re-read. Zero value disables config re-reading. By default, refreshing is disabled, send SIGHUP for config refresh.");
flag!(pub(super) DEFAULT_RETRY_STATUS_CODES: ArrayInt, "retryStatusCodes", ArrayInt::new(0),
    "Comma-separated list of default HTTP response status codes when esmauth re-tries the request on other backends. See https://docs.victoriametrics.com/victoriametrics/vmauth/#load-balancing for details");
flag!(pub(super) DEFAULT_LOAD_BALANCING_POLICY: String, "loadBalancingPolicy", "least_loaded".to_owned(),
    "The default load balancing policy to use for backend urls specified inside url_prefix section. Supported policies: least_loaded, first_available. See https://docs.victoriametrics.com/victoriametrics/vmauth/#load-balancing");
flag!(pub(super) DEFAULT_MERGE_QUERY_ARGS: ArrayString, "mergeQueryArgs", ArrayString::default(),
    "An optional list of client query arg names, which must be merged with args at backend urls. The rest of client query args are replaced by the corresponding query args from backend urls for security reasons; see https://docs.victoriametrics.com/victoriametrics/vmauth/#query-args-handling");
flag!(pub(super) DISCOVER_BACKEND_IPS_GLOBAL: bool, "discoverBackendIPs", false,
    "Whether to discover backend IPs via periodic DNS queries to hostnames specified in url_prefix. This may be useful when url_prefix points to a hostname with dynamically scaled instances behind it. See https://docs.victoriametrics.com/victoriametrics/vmauth/#discovering-backend-ips");
flag!(pub(super) DISCOVER_BACKEND_IPS_INTERVAL: Duration, "discoverBackendIPsInterval", Duration::from_secs(10),
    "The interval for re-discovering backend IPs if -discoverBackendIPs command-line flag is set. Too low value may lead to DNS errors");
flag!(pub(super) HTTP_AUTH_HEADER: ArrayString, "httpAuthHeader", ArrayString::default(),
    "HTTP request header to use for obtaining authorization tokens. By default auth tokens are read from Authorization request header");
