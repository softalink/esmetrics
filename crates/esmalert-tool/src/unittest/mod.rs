//! `app/vmalert-tool/unittest`: runs the unit tests of rules.
mod alerting;
mod file;
mod input;
mod recording;
mod server;
#[cfg(test)]
mod tests;
mod types;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use crossbeam_channel::bounded;
use esm_alert::remotewrite::DebugClient;
use esm_alert::rule::Group;
use esm_alert::{config, datasource, notifier, templates};
use esm_gotemplate::time::Duration;
use esm_http::url::{Url, Values};
use esm_runtime::gofmt::Quoted;
use esm_runtime::{fatalf, flagutil, logger, procutil, redact};
use esm_util::contextutil::Context;
use esm_util::pathutil::split_volume;

use file::{TestGroup, UnitTestFile};
use server::{Server, set_flag};

type LabelMap = BTreeMap<String, String>;

/// The command-line flags.
#[derive(Default)]
pub struct Options {
    pub files: Vec<String>,
    pub disable_alertgroup_label: bool,
    pub external_labels: Vec<String>,
    pub external_url: String,
    pub http_listen_port: String,
    pub logger_level: String,
    pub respect_group_interval: bool,
}

/// What the tests of all the files share.
struct Runner {
    /// Canceled by a signal.
    ctx: Context,
    server: Server,
    disable_alertgroup_label: bool,
    respect_group_interval: bool,
    external_labels: LabelMap,
}

fn parse_labels(labels: &[String]) -> LabelMap {
    let parse = |s: &String| match s.split_once('=') {
        Some((name, value)) => (name.to_owned(), value.to_owned()),
        None => fatalf!("missing '=' in `-label`. It must contain label in the form `name=value`; got {}", Quoted(s)),
    };
    labels.iter().filter(|s| !s.is_empty()).map(parse).collect()
}

/// Runs the tests of the files. Returns true if one of them failed.
pub fn unit_test(options: &Options) -> bool {
    // Two of the linked crates have this flag. The tool has no use for either.
    flagutil::exclude_flags(|name| name == "reloadAuthKey");
    set_flag("loggerLevel", if options.logger_level.is_empty() { "ERROR" } else { &options.logger_level });
    logger::init_no_log_flags();
    let external_url =
        Url::parse(&options.external_url).unwrap_or_else(|e| fatalf!("failed to parse external URL: {:#}", e));
    if let Err(e) = templates::load(&[], &external_url) {
        fatalf!("failed to load template: {:#}", e);
    }
    // These checks go before the start of the server, so that nothing is left behind when they fail.
    let files = config::read_from_fs(&options.files).unwrap_or_else(|e| {
        let files: Vec<_> = options.files.iter().map(|f| redact::url(f)).collect();
        fatalf!("failed to load test files {}: {:#}", Quoted(&format!("[{}]", files.join(" "))), e)
    });
    if files.is_empty() {
        fatalf!("no test file found");
    }
    let external_labels = parse_labels(&options.external_labels);
    let server = Server::start(&options.http_listen_port);
    if let Err(e) = notifier::init(external_labels.clone(), &options.external_url) {
        server.remove_storage();
        fatalf!("failed to init notifier: {:#}", e);
    }
    let runner = Arc::new(Runner {
        ctx: Context::new(),
        server,
        disable_alertgroup_label: options.disable_alertgroup_label,
        respect_group_interval: options.respect_group_interval,
        external_labels,
    });

    let (signal_tx, signal_rx) = bounded(1);
    let (failed_tx, failed_rx) = bounded(1);
    let tests = {
        let runner = Arc::clone(&runner);
        std::thread::spawn(move || {
            // The receiver is gone after a signal.
            let _ = failed_tx.send(runner.run_files(&files));
        })
    };
    std::thread::spawn(move || signal_tx.send(procutil::wait_for_sigterm()));
    let failed = crossbeam_channel::select! {
        recv(signal_rx) -> signal => {
            println!("received signal {}", if signal == Ok(2) { "interrupt" } else { "terminated" });
            runner.ctx.cancel();
            true
        }
        // The channel is closed without a result only if the tests panicked.
        recv(failed_rx) -> failed => failed.unwrap_or(true),
    };
    let _ = tests.join();
    if let Some(runner) = Arc::into_inner(runner)
        && let Err(e) = runner.server.stop()
    {
        fatalf!("cannot stop http server: {:#}", e);
    }
    failed
}

fn join_errors(errors: &[anyhow::Error]) -> String {
    let errors: Vec<String> = errors.iter().map(|e| format!("{e:#}")).collect();
    format!("[{}]", errors.join(" "))
}

/// The path of a rule file relative to the file with the tests.
fn resolve_rule_file(test_file: &str, rule_file: &str) -> String {
    if rule_file.is_empty() || std::path::Path::new(rule_file).is_absolute() || rule_file.starts_with("http") {
        return rule_file.to_owned();
    }
    let (volume, test_file) = split_volume(test_file);
    let dir = test_file.rsplit_once('/').map_or("", |(dir, _)| if dir.is_empty() { "/" } else { dir });
    let joined = esm_alert::esmalertutil::join_path(&[dir, rule_file]);
    if joined.is_empty() { ".".to_owned() } else { format!("{volume}{joined}") }
}

impl Runner {
    /// Stops at the first file which failed, and returns true then.
    fn run_files(&self, files: &BTreeMap<String, Vec<u8>>) -> bool {
        for (name, data) in files {
            let errors = self.run_file(name, data).unwrap_or_else(|e| vec![e]);
            if self.ctx.is_canceled() {
                return true;
            }
            if !errors.is_empty() {
                println!("FAILED");
                print!("failed to run unit test for file {}: \n{}", Quoted(&redact::url(name)), join_errors(&errors));
                return true;
            }
            println!("SUCCESS");
        }
        false
    }

    /// The errors of the tests in the file.
    fn run_file(&self, name: &str, data: &[u8]) -> Result<Vec<anyhow::Error>> {
        println!("\n\nUnit Testing:  {}", redact::url(name));
        let mut file = UnitTestFile::parse(data).context("failed to unmarshal file")?;
        let rule_files: Vec<String> = file.rule_files.iter().map(|f| resolve_rule_file(name, f)).collect();
        if file.evaluation_interval.0 == 0 {
            println!("evaluation_interval set to 1m by default");
            file.evaluation_interval = Duration::MINUTE;
        }
        let mut order = HashMap::new();
        for (i, group) in file.group_eval_order.iter().enumerate() {
            if order.insert(group.as_str(), i).is_some() {
                bail!("group name repeated in `group_eval_order`: {group}");
            }
        }
        let mut groups = config::parse(&rule_files, None, true).context("failed to parse `rule_files`")?;
        if groups.is_empty() {
            let shown: Vec<_> = rule_files.iter().map(|f| redact::url(f)).collect();
            bail!("found no rule group in [{}]", shown.join(" "));
        }
        groups.sort_by_key(|g| order.get(g.name.as_str()).copied().unwrap_or(0));

        let mut errors = Vec::new();
        for tg in file.tests.iter().take_while(|_| !self.ctx.is_canceled()) {
            match tg.verify(self.disable_alertgroup_label) {
                Ok(()) => {
                    let run = || self.run_test(tg, file.evaluation_interval, &groups);
                    self.server
                        .with_storage(|| run().unwrap_or_else(|e| vec![e]))
                        .into_iter()
                        .for_each(|e| errors.push(e));
                }
                Err(e) => errors.push(e),
            }
        }
        Ok(errors)
    }

    /// Runs the test cases with the current storage. The result contains the errors of the cases which failed.
    fn run_test(
        &self,
        tg: &TestGroup,
        eval_interval: Duration,
        group_configs: &[config::Group],
    ) -> Result<Vec<anyhow::Error>> {
        let rw =
            DebugClient::new().context("failed to init wr")?.ok_or_else(|| anyhow!("BUG: missing -remoteWrite.url"))?;
        let start = tg.start_time();
        input::write_input_series(&tg.input_series, tg.interval.unwrap_or(eval_interval), start, &rw)?;
        let q = datasource::init(Values::default()).context("failed to init datasource")?;

        // Groups without `interval` get the default one. If their own intervals are respected, it must be that of the file.
        let default_interval = if self.respect_group_interval { eval_interval } else { Duration::MINUTE };
        let mut labels = tg.external_labels.clone().unwrap_or_default();
        labels.extend(self.external_labels.clone());
        let new_group = |cfg| Group::new(cfg, &*q, default_interval, &labels);
        let groups: Vec<Arc<Group>> = group_configs.iter().map(new_group).collect();
        let interval = |g: &Group| if self.respect_group_interval { g.interval() } else { eval_interval };

        let mut expected = alerting::expected_alerts(tg);
        let mut errors = Vec::new();
        // Groups without rules are never evaluated. The loop walks the union of the evaluation times of the others.
        let mut next_eval: Vec<_> = groups.iter().filter(|g| !g.rules().is_empty()).map(|g| (g, start)).collect();
        let max_time = start + tg.max_eval_time();
        let mut ts = start;
        while ts <= max_time && !self.ctx.is_canceled() {
            for (g, next) in next_eval.iter_mut().filter(|(_, next)| *next <= ts) {
                *next = ts + interval(g);
                if let Some(e) = g.exec_once(&self.ctx, Some(&rw), ts).into_iter().next() {
                    let title = format!("\nfailed to exec group: {}, time: {ts}, err", Quoted(&g.name));
                    errors.push(e.context(title));
                    return Ok(errors);
                }
                // The next groups may use the results.
                esm_app_storage::debug_flush();
            }
            let end = max_time + Duration(1);
            let next_ts = next_eval.iter().map(|(_, next)| *next).fold(end, |a, b| a.min(b));
            // The alerts are checked after the last evaluation which isn't later than the time of the check.
            while let Some(entry) = expected.first_entry() {
                let time = *entry.key();
                if ts - start > time || time >= next_ts - start {
                    break;
                }
                let alerts = entry.remove();
                errors.extend(alerting::check_alerts(tg, &groups, time, &alerts, self.disable_alertgroup_label));
            }
            ts = next_ts;
        }
        errors.extend(recording::check_metricsql_cases(&self.ctx, &tg.metricsql_expr_tests, &*q, start));
        Ok(errors)
    }
}
