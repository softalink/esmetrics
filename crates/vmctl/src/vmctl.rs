//! `app/vmctl`: the commands and what they have in common.
mod actions;
mod flags;
mod influx;
mod opentsdb;
mod prometheus;
mod remoteread;
mod thanos;
mod utils;
mod vm_native;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context as _, Result};
use parking_lot::Mutex;
use vm_backup::Context;
use vm_http::client::Transport;
use vm_http::httputil::check_url;
use vm_http::netutil::enable_ipv6;
use vm_http::promauth::{self, BasicAuthConfig, HttpClientConfig, Secret, new_tls_transport};
use vm_http::pushmetrics;
use vm_runtime::gofmt::format_duration;
use vm_runtime::{buildinfo, clock, logger, procutil, redact};

use crate::backoff::Backoff;
use crate::cli::{self, App, Command, Flag};
use crate::secrets::Masker;
use crate::vm::{self, Importer, since};
use crate::{barpool, logf, stdlog, terminal};
use flags::*;

/// The importer to close on SIGINT and SIGTERM.
static IMPORTER: Mutex<Option<Arc<Importer>>> = Mutex::new(None);

fn commands() -> Vec<Command> {
    let command = |name, usage, flags: Vec<Vec<Flag>>, action| {
        let flags = merge_flags([vec![global_flags()], flags].concat());
        Command { name, usage, flags, action }
    };
    vec![
        command(
            "opentsdb",
            "Migrate time series from OpenTSDB",
            vec![otsdb_flags(), vm_flags()],
            actions::opentsdb as fn(&cli::Context) -> Result<()>,
        ),
        command("influx", "Migrate time series from InfluxDB", vec![influx_flags(), vm_flags()], actions::influx),
        command(
            "remote-read",
            "Migrate time series via Prometheus remote-read protocol",
            vec![remote_read_flags(), vm_flags()],
            actions::remote_read,
        ),
        command(
            "prometheus",
            "Migrate time series from Prometheus",
            vec![prom_flags(), vm_flags()],
            actions::prometheus,
        ),
        command(
            "mimir",
            "Migrate time series from Mimir object storage or local filesystem",
            vec![mimir_flags(), vm_flags()],
            actions::mimir,
        ),
        command(
            "thanos",
            "Migrate time series from Thanos blocks (supports raw and downsampled data)",
            vec![thanos_flags(), vm_flags()],
            actions::thanos,
        ),
        command(
            "vm-native",
            "Migrate time series between VictoriaMetrics installations",
            vec![state_flags(), vm_native_flags()],
            actions::vm_native,
        ),
        Command {
            name: "verify-block",
            usage: "Verifies exported block with VictoriaMetrics Native format",
            flags: vec![Flag::new("gunzip", cli::Kind::Bool(false), "Use GNU zip decompression for exported block")],
            action: actions::verify_block,
        },
    ]
}

fn before(c: &cli::Context) {
    pushmetrics::init_secret_flags();
    logger::init();
    utils::IS_SILENT.store(c.bool(GLOBAL_SILENT), Ordering::Relaxed);
    if c.bool(GLOBAL_DISABLE_PROGRESS_BAR) {
        barpool::disable();
    }
    enable_ipv6();
    pushmetrics::init_with(pushmetrics::Config {
        urls: c.strings(GLOBAL_PUSH_METRICS_URL),
        interval: Duration::from_nanos(u64::try_from(c.duration(GLOBAL_PUSH_METRICS_INTERVAL)).unwrap_or(0)),
        extra_labels: c.strings(GLOBAL_PUSH_EXTRA_LABELS),
        disable_compression: c.bool(GLOBAL_PUSH_DISABLE_COMPRESSION),
        headers: c.strings(GLOBAL_PUSH_HEADERS),
    });
}

/// Is canceled on SIGINT and SIGTERM.
fn main_context() -> &'static Context {
    static CONTEXT: std::sync::LazyLock<Context> = std::sync::LazyLock::new(Context::default);
    &CONTEXT
}

/// The version reported unless `VM_BUILD_VERSION` is set at build time.
const DEFAULT_VERSION: &str = concat!("vmctl-esmetrics-", env!("CARGO_PKG_VERSION"), "-tags-v1.159.0-12-gdc941f10");

pub fn main() {
    let start = clock::monotonic_nanos();
    buildinfo::set_version(option_env!("VM_BUILD_VERSION").unwrap_or(DEFAULT_VERSION));
    let app = App { name: "vmctl", usage: "VictoriaMetrics command-line tool", commands: commands(), before };
    std::thread::spawn(|| {
        procutil::wait_for_interrupt();
        terminal::restore_echo();
        stdlog::println("\r- Execution cancelled");
        let importer = IMPORTER.lock().take();
        if let Some(importer) = importer {
            importer.close();
        }
        main_context().cancel();
    });
    let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let result = app.run(&args);
    pushmetrics::stop_and_push();
    if let Err(e) = result {
        // Some errors end with a newline, which Go keeps.
        logf!("{e:#}\n");
        std::process::exit(1);
    }
    logf!("Total time: {}", format_duration(since(start)));
}

/// The TLS settings of a client in the flags.
fn tls_transport(
    c: &cli::Context,
    [cert_file, key_file, ca_file, server_name, insecure_skip_verify]: [&str; 5],
    metrics_prefix: &str,
) -> Result<Transport> {
    new_tls_transport(
        &c.string(cert_file),
        &c.string(key_file),
        &c.string(ca_file),
        &c.string(server_name),
        c.bool(insecure_skip_verify),
        metrics_prefix,
    )
}

fn backoff(c: &cli::Context, [retries, factor, min_duration]: [&str; 3]) -> Result<Backoff> {
    Backoff::new(c.int(retries), c.float(factor), c.duration(min_duration)).context("failed to create backoff object")
}

/// Returns auth config for the given basic auth credentials, bearer token and `^^`-separated list of headers in the
/// `key: value` form.
fn new_auth_config(username: &str, password: &str, bearer_token: &str, headers: &str) -> Result<promauth::Config> {
    let mut hcc = HttpClientConfig::default();
    if !username.is_empty() || !password.is_empty() {
        hcc.basic_auth = Some(BasicAuthConfig {
            username: username.to_owned(),
            password: Some(Secret(password.to_owned())),
            ..BasicAuthConfig::default()
        });
    }
    if !bearer_token.is_empty() {
        hcc.bearer_token = Some(Secret(bearer_token.to_owned()));
    }
    if !headers.is_empty() {
        hcc.headers = headers.split("^^").map(str::to_owned).collect();
    }
    hcc.new_config(".")
}

fn init_config_vm(c: &cli::Context) -> Result<vm::Config> {
    let addr = c.string(VM_ADDR);
    check_url(&addr).with_context(|| format!("invalid -{VM_ADDR}"))?;
    let shown_addr = redact::url(&addr);
    let tls_flags = [VM_CERT_FILE, VM_KEY_FILE, VM_CA_FILE, VM_SERVER_NAME, VM_INSECURE_SKIP_VERIFY];
    let transport = tls_transport(c, tls_flags, "vmctl_client")
        .with_context(|| format!("failed to create transport for -{VM_ADDR}={shown_addr:?}"))?;
    let backoff = backoff(c, [VM_BACKOFF_RETRIES, VM_BACKOFF_FACTOR, VM_BACKOFF_MIN_DURATION])?;
    let [username, password, bearer_token, headers] =
        [VM_USER, VM_PASSWORD, VM_BEARER_TOKEN, VM_HEADERS].map(|name| c.string(name));
    let auth_cfg = new_auth_config(&username, &password, &bearer_token, &headers)
        .with_context(|| format!("error initialize auth config for destination: {shown_addr}"))?;
    Ok(vm::Config {
        masker: Masker::new(&addr, &username, &password, &bearer_token, &headers),
        auth_cfg,
        transport,
        // As in Go, bigger numbers are truncated.
        concurrency: c.int(VM_CONCURRENCY) as u8,
        compress: c.bool(VM_COMPRESS),
        account_id: c.string(VM_ACCOUNT_ID),
        batch_size: c.int(VM_BATCH_SIZE),
        significant_figures: c.int(VM_SIGNIFICANT_FIGURES),
        round_digits: c.int(VM_ROUND_DIGITS),
        extra_labels: c.strings(VM_EXTRA_LABEL),
        rate_limit: c.int(VM_RATE_LIMIT),
        backoff,
        addr,
    })
}

/// Creates the importer for the flags. `close_on_signal` lets it send its last batches before the migration ends.
fn new_importer(c: &cli::Context, close_on_signal: bool) -> Result<Arc<Importer>> {
    let cfg = init_config_vm(c).context("failed to init VM configuration")?;
    let importer = Arc::new(Importer::new(main_context(), cfg).context("failed to create VM importer")?);
    if close_on_signal {
        *IMPORTER.lock() = Some(Arc::clone(&importer));
    }
    Ok(importer)
}

#[cfg(test)]
mod tests;
