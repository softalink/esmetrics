//! `/debug/pprof/*`. Go's profiles come from its runtime, so only the command line and the heap profile of programs
//! with a suitable allocator exist here.
use std::io::Write;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use esm_runtime::{counter, flagutil};

use super::errors::errorf;
use super::request::Request;
use super::response::ResponseWriter;

counter!(CMDLINE_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/cmdline\"}");
counter!(PROFILE_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/profile\"}");
counter!(SYMBOL_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/symbol\"}");
counter!(TRACE_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/trace\"}");
counter!(MUTEX_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/mutex\"}");
counter!(DEFAULT_REQUESTS, "vm_http_requests_total{path=\"/debug/pprof/default\"}");

/// Takes a heap profile in the format of pprof. It calls its argument once the sampling is on, before it takes the
/// profile.
pub type HeapProfiler = fn(&dyn Fn()) -> anyhow::Result<Vec<u8>>;

static HEAP_PROFILER: OnceLock<HeapProfiler> = OnceLock::new();

/// Sets what serves `/debug/pprof/heap`, which otherwise returns the status 404.
pub fn set_heap_profiler(profiler: HeapProfiler) {
    let _ = HEAP_PROFILER.set(profiler);
}

/// Waits for the number of seconds in the parameter `seconds`, unless the client leaves.
fn wait_seconds(r: &Request, seconds: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds) && !r.is_canceled() {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn serve_heap_profile(profiler: HeapProfiler, w: &mut ResponseWriter, r: &mut Request) {
    // Like Go, ignores invalid values.
    let seconds = r.form_value("seconds").parse().unwrap_or(0);
    match profiler(&|| wait_seconds(r, seconds)) {
        Ok(profile) => {
            w.set_header("Content-Type", "application/octet-stream");
            w.set_header("Content-Disposition", "attachment; filename=\"heap\"");
            let _ = w.write_all(&profile);
        }
        Err(err) => errorf(w, r, &super::with_status_code(err, 500)),
    }
}

pub(super) fn pprof_handler(profile: &str, w: &mut ResponseWriter, r: &mut Request) {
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
            let heap = if HEAP_PROFILER.get().is_some() { " <a href=\"heap\">heap</a>" } else { "" };
            let _ = writeln!(w, "<html><body><a href=\"cmdline\">cmdline</a>{heap}</body></html>");
        }
        "heap" if let Some(&profiler) = HEAP_PROFILER.get() => serve_heap_profile(profiler, w, r),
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
