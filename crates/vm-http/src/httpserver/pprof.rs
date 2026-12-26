//! `/debug/pprof/*`. Go's profiles come from its runtime, so only the command line exists here.
use std::io::Write;

use vm_runtime::{counter, flagutil};

use super::response::ResponseWriter;

counter!(CMDLINE_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/cmdline\"}");
counter!(PROFILE_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/profile\"}");
counter!(SYMBOL_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/symbol\"}");
counter!(TRACE_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/trace\"}");
counter!(MUTEX_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/mutex\"}");
counter!(DEFAULT_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/default\"}");

pub(super) fn pprof_handler(profile: &str, w: &mut ResponseWriter) {
    // Profiles which aren't served here are counted like the others.
    match profile {
        "cmdline" => &CMDLINE_REQUESTS,
        "profile" => &PROFILE_REQUESTS,
        "symbol" => &SYMBOL_REQUESTS,
        "trace" => &TRACE_REQUESTS,
        "mutex" => &MUTEX_REQUESTS,
        _ => &DEFAULT_REQUESTS,
    }
    .inc();
    w.set_header("X-Content-Type-Options", "nosniff");
    match profile {
        "cmdline" => {
            w.set_header("Content-Type", "text/plain; charset=utf-8");
            let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
            let _ = w.write_all(redact_args(&args).join("\0").as_bytes());
        }
        "" => {
            w.set_header("Content-Type", "text/html; charset=utf-8");
            let _ = w.write_all(b"<html><body><a href=\"cmdline\">cmdline</a></body></html>\n");
        }
        _ => w.error(&format!("profile {profile:?} isn't supported by this build"), 404),
    }
}

/// The command line with the values of secret flags and URL credentials masked. Go serves them as
/// is.
fn redact_args(args: &[String]) -> Vec<String> {
    crate::pushmetrics::init_secret_flags();
    flagutil::redact_args(args)
}

#[cfg(test)]
mod tests;
