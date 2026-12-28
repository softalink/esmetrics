//! `app/vmalert`: the application.
mod filters;
mod flags;
mod manager;
mod reload;
mod replay;
#[cfg(test)]
mod tests;
mod web;
mod web_html;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use vm_http::url::{Url, Values};
use vm_http::{httpserver, pushmetrics};
use vm_runtime::gofmt::Quoted;
use vm_runtime::{buildinfo, envflag, fatalf, infof, logger, procutil, redact};
use vm_util::contextutil::Context;

use crate::config::ValidateTemplateFn;
use crate::{config, datasource, notifier, remoteread, remotewrite, templates};
use flags::*;
use manager::Manager;

const USAGE: &str = "
vmalert processes alerts and recording rules.

See the docs at https://docs.victoriametrics.com/victoriametrics/vmalert/ .
";

const DEFAULT_LISTEN_ADDR: &str = ":8880";

/// The main function of the binary `vmalert`.
pub fn run() {
    envflag::parse(USAGE);
    init_secret_flags();
    buildinfo::init();
    logger::init();

    let mut listen_addrs = HTTP_LISTEN_ADDRS.get().to_vec();
    if listen_addrs.is_empty() {
        listen_addrs.push(DEFAULT_LISTEN_ADDR.to_owned());
    }
    httpserver::check_health(&listen_addrs);

    let external_url = external_url_flag();
    let external_url = get_external_url(&external_url)
        .unwrap_or_else(|e| fatalf!("failed to init external.url {}: {:#}", Quoted(&redact::url(&external_url)), e));
    let templates_path = RULE_TEMPLATES_PATH.get();
    if let Err(e) = templates::load(&templates_path, &external_url) {
        fatalf!("failed to load template {}: {:#}", quoted_list(&templates_path), e);
    }
    if DRY_RUN.get() {
        return dry_run();
    }
    if let Err(e) =
        notifier::init_alert_url_generator(&external_url, &EXTERNAL_ALERT_SOURCE.get(), VALIDATE_TEMPLATES.get())
    {
        fatalf!("failed to init `external.alert.source`: {:#}", e);
    }
    if REPLAY_FROM.get().is_empty() {
        serve(&listen_addrs, external_url);
    } else if let Err(e) = run_replay() {
        fatalf!("{:#}", e);
    }
}

/// Must be called after the flags are parsed and before the logger is initialized.
fn init_secret_flags() {
    remoteread::init_secret_flags();
    remotewrite::init_secret_flags();
    datasource::init_secret_flags();
    notifier::init_secret_flags();
    pushmetrics::init_secret_flags();
}

/// A list of paths as the logger of Go prints it for `%q`.
fn quoted_list(paths: &[String]) -> String {
    let paths: Vec<_> = paths.iter().map(|p| redact::url(p)).collect();
    Quoted(&format!("[{}]", paths.join(" "))).to_string()
}

/// The validation of `-rule.validateTemplates`.
fn template_validator() -> Option<ValidateTemplateFn> {
    VALIDATE_TEMPLATES.get().then_some(notifier::validate_templates as ValidateTemplateFn)
}

fn dry_run() {
    let paths = RULE_PATH.get();
    match config::parse(&paths, Some(notifier::validate_templates), true) {
        Ok(groups) if groups.is_empty() => fatalf!(
            "No rules for validation. Please specify path to file(s) with alerting and/or recording rules using `-rule` flag"
        ),
        Ok(_) => {}
        Err(e) => fatalf!("failed to parse {}: {:#}", quoted_list(&paths), e),
    }
}

fn parse_groups() -> Result<Vec<config::Group>> {
    config::parse(&RULE_PATH.get(), template_validator(), VALIDATE_EXPRESSIONS.get())
        .context("cannot parse configuration file")
}

fn run_replay() -> Result<()> {
    let rw = remotewrite::init(&Context::new())
        .context("failed to init remoteWrite")?
        .ok_or_else(|| anyhow!("remoteWrite.url can't be empty in replay mode"))?;
    let groups = parse_groups()?;
    // Keep VictoriaMetrics from caching queries and from aligning their boundaries.
    let mut params = Values::default();
    params.set("nocache", "1");
    let querier = datasource::init(params).context("failed to init datasource")?;
    let (total, dropped) = replay::replay(&groups, &*querier, &rw)?;
    if dropped > 0 {
        bail!("failed to push all generated samples to remote write url, dropped {dropped} samples out of {total}");
    }
    infof!("replay succeed!");
    Ok(())
}

fn serve(listen_addrs: &[String], external_url: Url) {
    metricsql::register_regexp_cache_metrics();
    let ctx = Context::new();
    let manager = new_manager(&ctx).unwrap_or_else(|e| fatalf!("failed to create manager: {:#}", e));
    let manager = Arc::new(manager);
    let paths: Vec<String> = RULE_PATH.get().iter().map(|p| redact::url(p).into_owned()).collect();
    infof!("reading rules configuration file from {}", Quoted(&paths.join(";")));
    let groups = parse_groups().unwrap_or_else(|e| fatalf!("{:#}", e));

    // The handler is registered before the start of the groups, so that a signal during it isn't lost.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1240
    let sighup = procutil::new_sighup_chan();
    if let Err(e) = manager.start(&ctx, &groups) {
        fatalf!("failed to start: {:#}", e);
    }
    let reloader = {
        let (ctx, manager) = (ctx.clone(), Arc::clone(&manager));
        std::thread::spawn(move || reload::config_reload(&ctx, &manager, groups, &external_url, &sighup))
    };

    // Register paths which could be protected by their own -*AuthKey flag.
    httpserver::register_auth_key_protected_paths(|r| web::is_auth_key_protected_path(r.path()));
    let handler = web::RequestHandler::new(Arc::clone(&manager));
    httpserver::serve(
        listen_addrs,
        httpserver::handler(move |w, r| handler.handle(w, r)),
        httpserver::ServeOptions { use_proxy_protocol: USE_PROXY_PROTOCOL.get(), ..Default::default() },
    );

    pushmetrics::init();
    let signal = procutil::wait_for_sigterm();
    // SIGINT; the only other one is SIGTERM.
    infof!("service received signal {}", if signal == 2 { "interrupt" } else { "terminated" });
    pushmetrics::stop();
    if let Err(e) = httpserver::stop(listen_addrs) {
        fatalf!("cannot stop the webservice: {:#}", e);
    }
    ctx.cancel();
    if let Err(e) = manager.close() {
        fatalf!("cannot stop the remotewrite: {:#}", e);
    }
    let _ = reloader.join();
}

/// The labels of `-external.label`.
fn parse_external_labels(form: &str) -> Result<BTreeMap<String, String>> {
    let parse = |s: &String| {
        let (name, value) = s.split_once('=').ok_or_else(|| {
            anyhow!("missing '=' in `-label`. It must contain label in the form `{form}`; got {}", Quoted(s))
        })?;
        Ok((name.to_owned(), value.to_owned()))
    };
    EXTERNAL_LABELS.get().iter().filter(|s| !s.is_empty()).map(parse).collect()
}

fn new_manager(ctx: &Context) -> Result<Manager> {
    let querier = datasource::init(Values::default()).context("failed to init datasource")?;
    let labels = parse_external_labels("Name=value")?;
    notifier::init(labels.clone(), &external_url_flag()).context("failed to init notifier")?;
    let rw = remotewrite::init(ctx).context("failed to init remoteWrite")?;
    let rw = rw.map(|rw| Arc::new(rw) as Arc<dyn remotewrite::RemoteWriter>);
    let rr = remoteread::init().context("failed to init remoteRead")?;
    Ok(Manager::new(querier, rw, rr, labels))
}

/// The URL as it is unless it has credentials, which are cut off. Unlike in Go they don't get into the links of
/// alerts, which the API shows.
fn without_userinfo(url: &str) -> String {
    match Url::parse(url) {
        Ok(parsed) if parsed.user.is_some() => Url { user: None, ..parsed }.to_string(),
        _ => url.to_owned(),
    }
}

fn external_url_flag() -> String {
    without_userinfo(&EXTERNAL_URL.get())
}

/// `-external.url`, or the host name with the port of the first `-httpListenAddr`.
fn get_external_url(custom_url: &str) -> Result<Url> {
    if custom_url.is_empty() {
        let addrs = HTTP_LISTEN_ADDRS.get();
        let addr = addrs.first().map_or(DEFAULT_LISTEN_ADDR, String::as_str);
        if addr.starts_with("unix:") {
            bail!("-external.url must be set when -httpListenAddr is a unix socket");
        }
        return hostname_as_external_url(addr, httpserver::is_tls(0));
    }
    let url = Url::parse(custom_url)?;
    if url.scheme != "http" && url.scheme != "https" {
        bail!(
            "invalid scheme {} in url {}, only 'http' and 'https' are supported",
            Quoted(&url.scheme),
            Quoted(&url.redacted())
        );
    }
    Ok(url)
}

fn hostname_as_external_url(addr: &str, is_tls: bool) -> Result<Url> {
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").context("failed to get hostname")?;
    let port = addr.split(':').nth(1).map(|port| format!(":{port}")).unwrap_or_default();
    let scheme = if is_tls { "https" } else { "http" };
    Url::parse(&format!("{scheme}://{}{port}", hostname.trim()))
}
