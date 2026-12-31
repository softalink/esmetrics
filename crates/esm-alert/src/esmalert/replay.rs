//! The replay mode.
use anyhow::{Context as _, Result, anyhow, bail};
use esm_gotemplate::time::{RFC3339, Time, parse_rfc3339};
use esm_runtime::gofmt::Quoted;
use esm_runtime::infof;

use super::flags::*;
use super::manager::evaluation_interval;
use super::parse_external_labels;
use crate::config;
use crate::datasource::QuerierBuilder;
use crate::remotewrite::{RemoteWriter, dropped_rows};
use crate::rule::{Group, ReplayOptions};

fn parse_time(flag: &str, value: &str) -> Result<Time> {
    parse_rfc3339(RFC3339, value).map_err(|e| anyhow!("failed to parse {flag}={}: {e}", Quoted(value)))
}

fn parse_options() -> Result<ReplayOptions> {
    let max_datapoints = REPLAY_MAX_DATAPOINTS.get();
    if max_datapoints < 1 {
        bail!("replay.maxDatapointsPerQuery can't be lower than 1");
    }
    let start = parse_time("replay.timeFrom", &REPLAY_FROM.get())?;
    let end = match REPLAY_TO.get().as_str() {
        // The same location as that of the start.
        "" => Time::now().in_location(start.location()),
        to => parse_time("replay.timeTo", to)?,
    };
    if end <= start {
        bail!("replay.timeTo={end} must be bigger than replay.timeFrom={start}");
    }
    println!("Replay mode:\nfrom: \t{start} \nto: \t{end} \nmax data points per request: {max_datapoints}");
    Ok(ReplayOptions {
        start,
        end,
        max_datapoints,
        rule_retry_attempts: REPLAY_RULE_RETRY_ATTEMPTS.get(),
        rules_delay: REPLAY_RULES_DELAY.get(),
        disable_progress_bar: DISABLE_PROGRESS_BAR.get(),
        rule_evaluation_concurrency: RULE_EVALUATION_CONCURRENCY.get(),
        continue_with_execution_err: CONTINUE_WITH_EXECUTION_ERR.get(),
    })
}

/// Evaluates the rules for the time between `-replay.timeFrom` and `-replay.timeTo`. Returns the number of the
/// generated samples, and of those which couldn't be written.
pub(super) fn replay(groups: &[config::Group], qb: &dyn QuerierBuilder, rw: &dyn RemoteWriter) -> Result<(usize, u64)> {
    let options = parse_options().context("replay failed")?;
    let labels = parse_external_labels("name=value").context("replay failed")?;
    let mut total = 0;
    for cfg in groups {
        total += Group::new(cfg, qb, evaluation_interval(), &labels).replay(&options, rw)?;
    }
    infof!("replay evaluation finished, generated {} samples", total);
    rw.close().context("replay failed: cannot close the remote write client")?;
    Ok((total, dropped_rows()))
}
