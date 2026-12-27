//! The request wrapper, the built-in routes and the auth and CSRF checks.
use std::io::Write;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use vm_runtime::{clock, counter, flagutil, metrics, panicf};

use super::errors::{errorf, redirect};
use super::flags;
use super::pprof::pprof_handler;
use super::request::Request;
use super::response::ResponseWriter;
use super::server::ServerState;
use crate::url::Url;

counter!(METRICS_REQUESTS, "vm_http_requests_total{path=\"/metrics\"}");
counter!(PPROF_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/\"}");
counter!(FAVICON_REQUESTS, "vm_http_requests_total{path=\"*/favicon.ico\"}");
counter!(AUTH_BASIC_REQUEST_ERRORS, "vm_http_request_errors_total{path=\"*\", reason=\"wrong_basic_auth\"}");
counter!(AUTH_KEY_REQUEST_ERRORS, "vm_http_request_errors_total{path=\"*\", reason=\"wrong_auth_key\"}");
counter!(UNSUPPORTED_REQUEST_ERRORS, "vm_http_request_errors_total{path=\"*\", reason=\"unsupported\"}");
counter!(REQUESTS_TOTAL, "vm_http_requests_all_total");

static METRICS_HANDLER_DURATION: LazyLock<std::sync::Arc<metrics::Histogram>> =
    LazyLock::new(|| metrics::get_or_create_histogram("vm_http_request_duration_seconds{path=\"/metrics\"}"));

const FAVICON: &[u8] = include_bytes!("favicon.ico");

fn hostname() -> &'static str {
    static HOSTNAME: LazyLock<String> = LazyLock::new(|| {
        let mut buf = [0u8; 256];
        // SAFETY: the pointer and length describe `buf`, and the last byte stays zero.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
        if rc != 0 {
            // The logger may be uninitialized yet.
            eprintln!("ERROR: cannot determine hostname: {}", std::io::Error::last_os_error());
            return "unknown".to_owned();
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(0);
        String::from_utf8_lossy(&buf[..end]).into_owned()
    });
    &HOSTNAME
}

/// Returns `-http.pathPrefix` with leading and trailing slashes, or `""`.
pub fn get_path_prefix() -> String {
    let prefix = flags::PATH_PREFIX.get();
    if prefix.is_empty() {
        return String::new();
    }
    let lead = if prefix.starts_with('/') { "" } else { "/" };
    let trail = if prefix.ends_with('/') { "" } else { "/" };
    format!("{lead}{prefix}{trail}")
}

/// What every request goes through before the routes.
pub(super) fn handler_wrapper(
    w: &mut ResponseWriter,
    r: &mut Request,
    rh: &dyn Fn(&mut ResponseWriter, &mut Request) -> bool,
) {
    let headers = [
        ("Strict-Transport-Security", flags::header_hsts()),
        ("X-Frame-Options", flags::header_frame_options()),
        ("Content-Security-Policy", flags::header_csp()),
    ];
    for (name, value) in headers {
        if !value.is_empty() {
            w.headers_mut().add(name, &value);
        }
    }
    if !flags::disable_server_hostname() {
        w.headers_mut().add("X-Server-Hostname", hostname());
    }
    REQUESTS_TOTAL.inc();

    let prefix = get_path_prefix();
    if !prefix.is_empty() {
        if r.url.path == prefix.trim_end_matches('/') {
            // Relative urls in browsers need the trailing slash.
            redirect(w, &prefix);
            return;
        }
        if !r.url.path.starts_with(&prefix) {
            let err = anyhow::anyhow!(
                "missing -http.pathPrefix={:?} in the requested path {:?}",
                flags::PATH_PREFIX.get(),
                r.url.path
            );
            errorf(w, r, &err);
            UNSUPPORTED_REQUEST_ERRORS.inc();
            return;
        }
        r.url.path.drain(..prefix.len() - 1);
        // Keeps `Url::path_bytes` working.
        if r.url.raw_path.starts_with(&prefix) {
            r.url.raw_path.drain(..prefix.len() - 1);
        }
    }

    if r.method == "OPTIONS" {
        enable_cors(w, r);
        w.write_header(204);
        return;
    }

    if rh(w, r) {
        return;
    }
    let err = anyhow::anyhow!("unsupported path requested: {:?}", r.url.path);
    errorf(w, r, &err);
    UNSUPPORTED_REQUEST_ERRORS.inc();
}

/// Serves the built-in routes, checking basic auth before passing the rest to `rh`.
pub(super) fn builtin_routes_handler(
    s: &ServerState,
    r: &mut Request,
    w: &mut ResponseWriter,
    rh: &dyn Fn(&mut ResponseWriter, &mut Request) -> bool,
) -> bool {
    if r.url.path.ends_with("/favicon.ico") {
        w.set_header("Cache-Control", "max-age=3600");
        FAVICON_REQUESTS.inc();
        let _ = w.write_all(FAVICON);
        return true;
    }
    match r.url.path.as_str() {
        "/health" => {
            w.set_header("Content-Type", "text/plain; charset=utf-8");
            let deadline = s.shutdown_delay_deadline.load(std::sync::atomic::Ordering::Acquire);
            if deadline <= 0 {
                let _ = w.write_all(b"OK");
                return true;
            }
            // Load balancers must notice this and route new requests elsewhere.
            let left = Duration::from_nanos(deadline.saturating_sub(clock::now_nanos()).max(0).unsigned_abs());
            w.error(
                &format!("The server is in delayed shutdown mode, which will end in {:.3}s", left.as_secs_f64()),
                503,
            );
            true
        }
        // For compatibility with InfluxDB agents.
        "/ping" => {
            let verbose = r.form_value("verbose") == "true";
            w.write_header(if verbose { 200 } else { 204 });
            true
        }
        "/metrics" => {
            METRICS_REQUESTS.inc();
            if !check_auth_flag(w, r, flags::METRICS_AUTH_KEY.get()) {
                return true;
            }
            let start = clock::monotonic_nanos();
            w.set_header("Content-Type", "text/plain; charset=utf-8");
            let mut page = String::new();
            vm_runtime::appmetrics::write_prometheus_metrics(&mut page);
            let _ = w.write_all(page.as_bytes());
            METRICS_HANDLER_DURATION.update_duration(start);
            true
        }
        "/flags" => {
            if !check_auth_flag(w, r, flags::FLAGS_AUTH_KEY.get()) {
                return true;
            }
            w.set_header("Content-Type", "text/plain; charset=utf-8");
            let mut page = String::new();
            flagutil::write_flags(&mut page);
            let _ = w.write_all(page.as_bytes());
            true
        }
        // For compatibility with Prometheus.
        "/-/healthy" => {
            let _ = w.write_all(b"VictoriaMetrics is Healthy.\n");
            true
        }
        "/-/ready" => {
            let _ = w.write_all(b"VictoriaMetrics is Ready.\n");
            true
        }
        "/robots.txt" => {
            let _ = w.write_all(b"User-agent: *\nDisallow: /\n");
            true
        }
        path => {
            if let Some(profile) = path.strip_prefix("/debug/pprof/") {
                PPROF_REQUESTS.inc();
                let profile = profile.to_owned();
                if !check_auth_flag(w, r, flags::PPROF_AUTH_KEY.get()) {
                    return true;
                }
                pprof_handler(&profile, w, r);
                return true;
            }
            // Handlers with their own authKey check basic auth themselves.
            if !is_protected_by_auth_flag(r) && !check_basic_auth(w, r) {
                return true;
            }
            rh(w, r)
        }
    }
}

type PathPredicate = Box<dyn Fn(&Request) -> bool + Send + Sync>;

static AUTH_KEY_PROTECTED: OnceLock<PathPredicate> = OnceLock::new();

/// Registers `f`, which returns true for the requests whose handlers check their own
/// `-*AuthKey` flag. Call it once, before [`serve`](super::serve).
pub fn register_auth_key_protected_paths(f: impl Fn(&Request) -> bool + Send + Sync + 'static) {
    if AUTH_KEY_PROTECTED.set(Box::new(f)).is_err() {
        panicf!("BUG: RegisterAuthKeyProtectedPathsFunc() must be called only once before Serve()");
    }
}

fn is_protected_by_auth_flag(r: &Request) -> bool {
    AUTH_KEY_PROTECTED.get().is_some_and(|f| f(r))
}

/// Checks the `authKey` argument against `expected`, or basic auth if `expected` is empty.
/// Writes the error response if the check fails.
pub fn check_auth_flag(w: &mut ResponseWriter, r: &mut Request, expected: &flagutil::Password) -> bool {
    let value = expected.get_password();
    if value.is_empty() {
        return check_basic_auth(w, r);
    }
    let got = r.form_value("authKey");
    let message = if got.is_empty() {
        format!("Expected to receive non-empty authKey when -{} is set", expected.name())
    } else if got != value {
        format!("The provided authKey doesn't match -{}", expected.name())
    } else {
        return true;
    };
    AUTH_KEY_REQUEST_ERRORS.inc();
    w.error(&message, 401);
    false
}

/// Checks the `-httpAuth.*` credentials if they are set, writing the error response on failure.
pub fn check_basic_auth(w: &mut ResponseWriter, r: &Request) -> bool {
    let expected_user = flags::auth_username();
    if expected_user.is_empty() {
        return true;
    }
    if let Some((user, password)) = r.basic_auth() {
        if user == expected_user && password == flags::auth_password() {
            return true;
        }
        AUTH_BASIC_REQUEST_ERRORS.inc();
    }
    w.set_header("WWW-Authenticate", "Basic realm=\"VictoriaMetrics\"");
    w.error("", 401);
    false
}

/// Rejects safe methods and cross-origin browser requests to state-changing handlers.
/// Writes the error response and returns false if the request is rejected.
pub fn check_csrf(w: &mut ResponseWriter, r: &Request) -> bool {
    if matches!(r.method.as_str(), "GET" | "HEAD" | "OPTIONS") {
        w.set_header("Allow", "POST, PUT, PATCH, DELETE");
        w.error(&format!("{} method isn't allowed for state-changing requests. Use POST instead.", r.method), 405);
        return false;
    }
    if let Err(message) = check_cross_origin(r) {
        w.error(message, 403);
        return false;
    }
    true
}

/// Go's `http.CrossOriginProtection.Check` for unsafe methods.
fn check_cross_origin(r: &Request) -> Result<(), &'static str> {
    match r.header("Sec-Fetch-Site") {
        "" => {}
        "same-origin" | "none" => return Ok(()),
        _ => return Err("cross-origin request detected from Sec-Fetch-Site header"),
    }
    let origin = r.header("Origin");
    if origin.is_empty() || Url::parse(origin).is_ok_and(|o| o.host == r.host) {
        return Ok(());
    }
    Err(
        "cross-origin request detected, and/or browser is out of date: Sec-Fetch-Site is missing, and Origin does not match Host",
    )
}

/// Adds the CORS headers unless `-http.disableCORS` is set.
pub fn enable_cors(w: &mut ResponseWriter, _r: &Request) {
    if flags::disable_cors() {
        return;
    }
    for name in ["Access-Control-Allow-Origin", "Access-Control-Allow-Methods", "Access-Control-Allow-Headers"] {
        w.set_header(name, "*");
    }
}

#[cfg(test)]
mod tests;
