//! The flags of `lib/httpserver`. Handlers read the ones tests change through accessors.
use std::time::Duration;

use esm_runtime::flag;
use esm_runtime::flagutil::{ArrayBool, ArrayString, Password};

flag!(
    pub(super) TLS_ENABLE: ArrayBool,
    "tls",
    ArrayBool::default(),
    "Whether to enable TLS for incoming HTTP requests at the given -httpListenAddr (aka https). -tlsCertFile and -tlsKeyFile must be set if -tls is set. See also -mtls"
);
flag!(
    pub(super) TLS_CERT_FILE: ArrayString,
    "tlsCertFile",
    ArrayString::default(),
    "Path to file with TLS certificate for the corresponding -httpListenAddr if -tls is set. Prefer ECDSA certs instead of RSA certs as RSA certs are slower. The provided certificate file is automatically re-read every second, so it can be dynamically updated. See also -tlsAutocertHosts"
);
flag!(
    pub(super) TLS_KEY_FILE: ArrayString,
    "tlsKeyFile",
    ArrayString::default(),
    "Path to file with TLS key for the corresponding -httpListenAddr if -tls is set. The provided key file is automatically re-read every second, so it can be dynamically updated. See also -tlsAutocertHosts"
);
flag!(
    pub(super) TLS_CIPHER_SUITES: ArrayString,
    "tlsCipherSuites",
    ArrayString::default(),
    "Optional list of TLS cipher suites for incoming requests over HTTPS if -tls is set. See the list of supported cipher suites at https://pkg.go.dev/crypto/tls#pkg-constants"
);
flag!(
    pub(super) TLS_MIN_VERSION: ArrayString,
    "tlsMinVersion",
    ArrayString::default(),
    "Optional minimum TLS version to use for the corresponding -httpListenAddr if -tls is set. Supported values: TLS10, TLS11, TLS12, TLS13"
);
flag!(
    pub(super) PATH_PREFIX: String,
    "http.pathPrefix",
    String::new(),
    "An optional prefix to add to all the paths handled by http server. For example, if '-http.pathPrefix=/foo/bar' is set, then all the http requests will be handled on '/foo/bar/*' paths. This may be useful for proxied requests. See https://www.robustperception.io/using-external-urls-and-proxies-with-prometheus"
);
flag!(
    pub(super) HTTP_AUTH_USERNAME: String,
    "httpAuth.username",
    String::new(),
    "Username for HTTP server's Basic Auth. The authentication is disabled if empty. See also -httpAuth.password"
);
flag!(
    pub(super) HTTP_AUTH_PASSWORD: Password,
    "httpAuth.password",
    Password::new("httpAuth.password"),
    "Password for HTTP server's Basic Auth. The authentication is disabled if -httpAuth.username is empty"
);
flag!(
    pub(super) METRICS_AUTH_KEY: Password,
    "metricsAuthKey",
    Password::new("metricsAuthKey"),
    "Auth key for /metrics endpoint. It must be passed via authKey query arg. It overrides -httpAuth.*"
);
flag!(
    pub(super) FLAGS_AUTH_KEY: Password,
    "flagsAuthKey",
    Password::new("flagsAuthKey"),
    "Auth key for /flags endpoint. It must be passed via authKey query arg. It overrides -httpAuth.*"
);
flag!(
    pub(super) PPROF_AUTH_KEY: Password,
    "pprofAuthKey",
    Password::new("pprofAuthKey"),
    "Auth key for /debug/pprof/* endpoints. It must be passed via authKey query arg. It overrides -httpAuth.*"
);
flag!(
    pub(super) DISABLE_KEEP_ALIVE: bool,
    "http.disableKeepAlive",
    false,
    "Whether to disable HTTP keep-alive for incoming connections at -httpListenAddr"
);
flag!(
    pub(super) DISABLE_RESPONSE_COMPRESSION: bool,
    "http.disableResponseCompression",
    false,
    "Disable compression of HTTP responses to save CPU resources. By default, compression is enabled to save network bandwidth"
);
flag!(
    pub(super) MAX_GRACEFUL_SHUTDOWN_DURATION: Duration,
    "http.maxGracefulShutdownDuration",
    Duration::from_secs(7),
    "The maximum duration for a graceful shutdown of the HTTP server. During this period the server stops accepting new connections, but it will continue serving existing connections. The remaining in-flight requests are canceled before the deadline, so the shutdown can finish within this duration. A highly loaded server may require increased value for a graceful shutdown"
);
flag!(
    pub(super) SHUTDOWN_DELAY: Duration,
    "http.shutdownDelay",
    Duration::ZERO,
    "Optional delay before http server shutdown. During this delay, the server returns non-OK responses from /health page, so load balancers can route new requests to other servers"
);
flag!(
    pub(super) IDLE_CONN_TIMEOUT: Duration,
    "http.idleConnTimeout",
    Duration::from_secs(60),
    "Timeout for incoming idle http connections"
);
flag!(
    pub(super) CONN_TIMEOUT: Duration,
    "http.connTimeout",
    Duration::from_secs(120),
    "Incoming connections to -httpListenAddr are closed after the configured timeout. This may help evenly spreading load among a cluster of services behind TCP-level load balancer. Zero value disables closing of incoming connections"
);
flag!(
    pub(super) HEADER_HSTS: String,
    "http.header.hsts",
    String::new(),
    "Value for 'Strict-Transport-Security' header, recommended: 'max-age=31536000; includeSubDomains'"
);
flag!(
    pub(super) HEADER_FRAME_OPTIONS: String,
    "http.header.frameOptions",
    String::new(),
    "Value for 'X-Frame-Options' header"
);
flag!(
    pub(super) HEADER_CSP: String,
    "http.header.csp",
    String::new(),
    "Value for 'Content-Security-Policy' header, recommended: \"default-src 'self'\""
);
flag!(
    pub(super) HEADER_DISABLE_SERVER_HOSTNAME: bool,
    "http.header.disableServerHostname",
    false,
    "Whether to disable 'X-Server-Hostname' header in HTTP responses"
);
flag!(
    pub(super) DISABLE_CORS: bool,
    "http.disableCORS",
    false,
    "Disable CORS for all origins (*)"
);

/// Per-thread values replacing the flags, since flags can't change once read.
#[cfg(test)]
#[derive(Default)]
pub(super) struct TestFlags {
    pub auth_username: Option<String>,
    pub auth_password: Option<String>,
    pub disable_cors: Option<bool>,
    pub hsts: Option<String>,
    pub frame_options: Option<String>,
    pub csp: Option<String>,
    pub disable_server_hostname: Option<bool>,
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_FLAGS: std::cell::RefCell<TestFlags> = Default::default();
}

macro_rules! accessor {
    ($name:ident, $field:ident, $flag:ident, $t:ty, $read:expr) => {
        pub(super) fn $name() -> $t {
            #[cfg(test)]
            if let Some(v) = TEST_FLAGS.with_borrow(|f| f.$field.clone()) {
                return v.into();
            }
            ($read)($flag.get())
        }
    };
}
use std::borrow::Cow;

#[allow(clippy::ptr_arg)] // The accessors pass the flag value as it is.
fn borrowed(s: &'static String) -> Cow<'static, str> {
    Cow::Borrowed(s)
}

accessor!(auth_username, auth_username, HTTP_AUTH_USERNAME, Cow<'static, str>, borrowed);
accessor!(auth_password, auth_password, HTTP_AUTH_PASSWORD, Cow<'static, str>, |p: &Password| Cow::Owned(
    p.get_password()
));
accessor!(disable_cors, disable_cors, DISABLE_CORS, bool, |v: &bool| *v);
accessor!(header_hsts, hsts, HEADER_HSTS, Cow<'static, str>, borrowed);
accessor!(header_frame_options, frame_options, HEADER_FRAME_OPTIONS, Cow<'static, str>, borrowed);
accessor!(header_csp, csp, HEADER_CSP, Cow<'static, str>, borrowed);
accessor!(disable_server_hostname, disable_server_hostname, HEADER_DISABLE_SERVER_HOSTNAME, bool, |v: &bool| *v);
