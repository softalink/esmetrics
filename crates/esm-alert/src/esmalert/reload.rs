//! Reloading the config files.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result};
use crossbeam_channel::{Receiver, never, select, tick};
use esm_http::url::Url;
use esm_runtime::metrics::{self, Counter};
use esm_runtime::{errorf, infof};
use esm_util::contextutil::Context;
use esm_util::fasttime;
use parking_lot::RwLock;

use super::flags::*;
use super::manager::Manager;
use super::{quoted_list, template_validator};
use crate::{config, notifier, templates};

struct Metrics {
    reloads: Arc<Counter>,
    reload_errors: Arc<Counter>,
    success: AtomicU64,
    timestamp: Arc<Counter>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| {
    metrics::register_gauge("vmalert_config_last_reload_successful", || METRICS.success.load(Ordering::Relaxed) as f64);
    Metrics {
        reloads: metrics::new_counter("vmalert_config_last_reload_total"),
        reload_errors: metrics::new_counter("vmalert_config_last_reload_errors_total"),
        success: AtomicU64::new(0),
        timestamp: metrics::new_counter("vmalert_config_last_reload_success_timestamp_seconds"),
    }
});

esm_runtime::inventory::submit! {
    metrics::Init(|| {
        LazyLock::force(&METRICS);
    })
}

/// The error of the last reload, for the UI.
static LAST_CONFIG_ERROR: RwLock<Option<String>> = RwLock::new(None);

pub(super) fn last_config_error() -> Option<String> {
    LAST_CONFIG_ERROR.read().clone()
}

/// Whether the last reload was successful.
#[cfg(test)]
pub(super) fn is_config_successful() -> bool {
    METRICS.success.load(Ordering::Relaxed) == 1
}

fn set_config_success() {
    METRICS.success.store(1, Ordering::Relaxed);
    *LAST_CONFIG_ERROR.write() = None;
}

fn set_config_error(err: &anyhow::Error) {
    METRICS.reload_errors.inc();
    METRICS.success.store(0, Ordering::Relaxed);
    // The outermost text is only for the log.
    let causes: Vec<String> = err.chain().skip(1).map(ToString::to_string).collect();
    *LAST_CONFIG_ERROR.write() = Some(causes.join(": "));
}

/// Reloads the files on SIGHUP and every `-configCheckInterval`, until the context is canceled.
pub(super) fn config_reload(
    ctx: &Context,
    manager: &Manager,
    mut groups: Vec<config::Group>,
    external_url: &Url,
    sighup: &Receiver<i32>,
) {
    let interval = CONFIG_CHECK_INTERVAL.get();
    let ticker = if interval.is_zero() { never() } else { tick(interval) };
    // A successful state at the start improves the conditions of alerts.
    set_config_success();
    METRICS.timestamp.set(fasttime::unix_timestamp());
    while !ctx.is_canceled() {
        let is_silent;
        select! {
            recv(ctx.done()) -> _ => return,
            recv(sighup) -> _ => {
                let templates = RULE_TEMPLATES_PATH.get();
                let templates =
                    if templates.is_empty() { String::new() } else { format!("and templates {} ", quoted_list(&templates)) };
                infof!("SIGHUP received. Going to reload rules {} {}...", quoted_list(&RULE_PATH.get()), templates);
                METRICS.reloads.inc();
                is_silent = false;
            }
            // The periodical checks don't log anything.
            recv(ticker) -> _ => is_silent = true,
        }
        match reload(ctx, manager, &groups, external_url, is_silent) {
            Ok(Some(new_groups)) => {
                groups = new_groups;
                set_config_success();
                METRICS.timestamp.set(fasttime::unix_timestamp());
                infof!("Rules reloaded successfully from {}", quoted_list(&RULE_PATH.get()));
            }
            // A previous reload may have failed because of a change which was reverted.
            Ok(None) => set_config_success(),
            Err(e) => {
                set_config_error(&e);
                errorf!("{:#}", e);
            }
        }
    }
}

/// Returns the new groups if they differ from `groups`.
fn reload(
    ctx: &Context,
    manager: &Manager,
    groups: &[config::Group],
    external_url: &Url,
    is_silent: bool,
) -> Result<Option<Vec<config::Group>>> {
    notifier::reload().context("failed to reload notifier config")?;
    templates::load(&RULE_TEMPLATES_PATH.get(), external_url).context("failed to load new templates")?;
    let parse = if is_silent { config::parse_silent } else { config::parse };
    let new_groups = parse(&RULE_PATH.get(), template_validator(), VALIDATE_EXPRESSIONS.get())
        .context("cannot parse configuration file")?;
    let is_changed = !configs_equal(&new_groups, groups);
    if is_changed {
        manager.update(ctx, &new_groups, false).context("error while reloading rules")?;
    }
    templates::reload();
    Ok(is_changed.then_some(new_groups))
}

/// Compares the files and checksums regardless of the order of the groups.
fn configs_equal(a: &[config::Group], b: &[config::Group]) -> bool {
    let sorted = |groups: &[config::Group]| {
        let mut keys: Vec<_> = groups.iter().map(|g| (g.file.clone(), g.name.clone(), g.checksum.clone())).collect();
        keys.sort();
        keys
    };
    sorted(a) == sorted(b)
}
