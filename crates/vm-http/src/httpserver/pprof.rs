//! `/debug/pprof/*`. Go's profiles come from its runtime, so only the command line exists here.
use std::io::Write;

use super::response::ResponseWriter;

pub(super) fn pprof_handler(profile: &str, w: &mut ResponseWriter) {
    w.set_header("X-Content-Type-Options", "nosniff");
    match profile {
        "cmdline" => {
            w.set_header("Content-Type", "text/plain; charset=utf-8");
            let args: Vec<String> = std::env::args().collect();
            let _ = w.write_all(args.join("\0").as_bytes());
        }
        "" => {
            w.set_header("Content-Type", "text/html; charset=utf-8");
            let _ = w.write_all(b"<html><body><a href=\"cmdline\">cmdline</a></body></html>\n");
        }
        _ => w.error(&format!("profile {profile:?} isn't supported by this build"), 404),
    }
}
