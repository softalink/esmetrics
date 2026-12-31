//! Port of `app/vmalert-tool`: the binary which runs unit tests of alerting and recording rules.
mod cli;
mod unittest;

use std::io::Write;
use std::process::ExitCode;
use std::time::Instant;

use esm_gotemplate::time::{Duration, Time};
use esm_runtime::{buildinfo, procutil};

/// The version reported unless `VM_BUILD_VERSION` is set at build time. It names the VictoriaMetrics release
/// this port follows.
const DEFAULT_VERSION: &str =
    concat!("vmalert-tool-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10");

/// `log.Printf`.
fn log(message: &str) {
    // The output goes first. Nothing can be done if it is closed.
    let _ = std::io::stdout().flush();
    eprintln!("{} {message}", Time::now().local().format("2006/01/02 15:04:05"));
}

fn main() -> ExitCode {
    let start = Instant::now();
    // This must be done before opening any files or connections. A failure only lowers the possible concurrency.
    let _ = procutil::raise_open_files_limit();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    esm_http::httpserver::set_heap_profiler(esm_alloc::heap_profile);
    let args: Vec<String> = std::env::args().skip(1).collect();
    match cli::run(&args) {
        Ok(()) => {
            log(&format!("Total time: {}", Duration::from(start.elapsed())));
            ExitCode::SUCCESS
        }
        Err(cli::Error::Failed(message)) => {
            log(&message);
            ExitCode::from(1)
        }
        Err(cli::Error::NoHelpTopic(topic)) => {
            eprintln!("No help topic for '{topic}'");
            ExitCode::from(3)
        }
    }
}
