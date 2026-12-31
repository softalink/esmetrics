//! `lib/httpserver`: the HTTP/1.1 server with the built-in routes.
//!
//! Every connection has a blocking thread. A handler gets a [`ResponseWriter`] and a
//! [`Request`] whose body is read from the socket as the handler consumes it.
mod errors;
mod flags;
mod framing;
mod healthcheck;
mod multipart;
mod path;
mod pprof;
mod prometheus;
mod request;
mod response;
mod routes;
mod server;
mod static_files;

use std::sync::Arc;

use esm_runtime::flagutil::ArrayBool;

pub use crate::wire::{BareLf, ChunkSizes, MAX_CHUNK_LINE, check_chunk_end, trailers_len};
pub(crate) use errors::html_escape;
pub use errors::{
    ErrorWithStatusCode, error_logger, errorf, get_quoted_remote_addr, get_request_uri, is_secret_param, log_error,
    log_http_error, mask_request_uri, redacted_url, redirect, send_error, with_status_code, write_api_help,
};
pub use framing::BodyFraming;
pub use healthcheck::check_health;
pub use path::{Path, parse_path, parse_path_and_headers, parse_tenant_path};
pub use pprof::set_heap_profiler;
pub use prometheus::{UserReadableError, invalid_param_error, send_prometheus_error, write_prometheus_error_response};
pub use request::{Body, ConnBody, ReadLimit, Request};
pub use response::{ResponseWriter, status_text};
pub use routes::{
    check_auth_flag, check_basic_auth, check_csrf, enable_cors, get_path_prefix, register_auth_key_protected_paths,
};
pub use server::{local_addr, serve, stop};
pub use static_files::serve_static;

/// Serves a request. Returns false if the path isn't handled.
pub type Handler = dyn Fn(&mut ResponseWriter, &mut Request) -> bool + Send + Sync;

/// Optional settings of [`serve`].
#[derive(Clone, Debug, Default)]
pub struct ServeOptions {
    /// Per address: whether connections start with a proxy protocol header.
    pub use_proxy_protocol: ArrayBool,
    /// Skips `/health`, `/debug/pprof` and the other built-in routes together with the
    /// basic auth and authKey checks. For proxies which authorize and route on their own.
    pub disable_builtin_routes: bool,
}

/// Wraps a closure as a [`Handler`].
pub fn handler(f: impl Fn(&mut ResponseWriter, &mut Request) -> bool + Send + Sync + 'static) -> Arc<Handler> {
    Arc::new(f)
}

/// Whether TLS is enabled for the `-httpListenAddr` at `idx`.
pub fn is_tls(idx: usize) -> bool {
    flags::TLS_ENABLE.get().get_optional_arg(idx)
}
