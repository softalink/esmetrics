//! The evaluation of groups for a time in the past.
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail};
use esm_gotemplate::time::{Duration, Time};
use esm_http::httpserver::ErrorWithStatusCode;
use esm_runtime::gofmt::Quoted;
use esm_runtime::{clock, errorf};
use esm_util::contextutil::Context;
use parking_lot::Mutex;

use super::{Group, Rule};
use crate::remotewrite::RemoteWriter;

#[derive(Clone, Debug)]
pub struct ReplayOptions {
    pub start: Time,
    pub end: Time,
    /// The maximum number of points of a request.
    pub max_datapoints: i64,
    /// How often a request is tried.
    pub rule_retry_attempts: i64,
    /// The pause between rules, during which the remote storage may flush its data for chained rules.
    pub rules_delay: std::time::Duration,
    pub disable_progress_bar: bool,
    /// The number of concurrent requests of a rule.
    pub rule_evaluation_concurrency: i64,
    /// Skips the requests which the datasource refuses, instead of failing.
    pub continue_with_execution_err: bool,
}

/// Splits a time range into parts.
pub(super) struct RangeIterator {
    pub step: Duration,
    pub start: Time,
    pub end: Time,
    pub iter: i64,
}

impl Iterator for RangeIterator {
    type Item = (Time, Time);

    fn next(&mut self) -> Option<(Time, Time)> {
        let start = self.start + Duration(self.step.0.checked_mul(self.iter)?);
        if start >= self.end {
            return None;
        }
        self.iter += 1;
        Some((start, (start + self.step).min(self.end)))
    }
}

/// Shows the progress on stderr.
struct ProgressBar {
    total: usize,
    done: Mutex<usize>,
    start: i64,
}

impl ProgressBar {
    fn new(total: usize) -> Self {
        let bar = Self { total, done: Mutex::new(0), start: clock::monotonic_nanos() };
        bar.show(0);
        bar
    }

    fn increment(&self) {
        let mut done = self.done.lock();
        *done += 1;
        self.show(*done);
    }

    fn show(&self, done: usize) {
        const WIDTH: usize = 40;
        let ratio = done as f64 / self.total.max(1) as f64;
        let filled = ((ratio * WIDTH as f64) as usize).min(WIDTH);
        let bar = format!("{}{}", "-".repeat(filled), "_".repeat(WIDTH - filled));
        let elapsed = (clock::monotonic_nanos() - self.start) as f64 / 1e9;
        let speed = if elapsed > 0.0 { done as f64 / elapsed } else { 0.0 };
        let total = self.total;
        // Nothing depends on the progress being shown.
        let _ = write!(std::io::stderr(), "\r{done} / {total} [{bar}] {:.2}% {speed:.0} p/s", ratio * 100.0);
    }

    fn finish(&self) {
        let _ = writeln!(std::io::stderr());
    }
}

/// A replay of a group in progress.
struct Replay<'a> {
    options: &'a ReplayOptions,
    step: Duration,
    rw: &'a dyn RemoteWriter,
    /// Set after a failure, which stops the other threads.
    has_failed: AtomicBool,
}

/// Calls `f` for the items with up to `concurrency` threads. Returns the sum of the results or the first error.
fn sum_concurrently<T: Send>(
    items: impl Iterator<Item = T> + Send,
    concurrency: usize,
    has_failed: &AtomicBool,
    f: impl Fn(T) -> Result<usize> + Sync,
) -> Result<usize> {
    let (items, total, error) = (Mutex::new(items), AtomicUsize::new(0), Mutex::new(None));
    let work = || {
        while !has_failed.load(Ordering::Relaxed) {
            let next = items.lock().next();
            let Some(item) = next else { return };
            match f(item) {
                Ok(n) => {
                    total.fetch_add(n, Ordering::Relaxed);
                }
                Err(e) => {
                    has_failed.store(true, Ordering::Relaxed);
                    error.lock().get_or_insert(e);
                }
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 1..concurrency {
            s.spawn(work);
        }
        work();
    });
    error.into_inner().map_or(Ok(total.into_inner()), Err)
}

impl Group {
    /// Evaluates the rules for the time range, and writes the results to `rw`. Returns the number of samples.
    pub fn replay(&self, options: &ReplayOptions, rw: &dyn RemoteWriter) -> Result<usize> {
        let (rules, mut concurrency, limit) = {
            let s = self.settings.read();
            (s.rules.clone(), usize::try_from(s.concurrency).unwrap_or(1).max(1), s.limit)
        };
        let step = Duration(self.interval.0.saturating_mul(options.max_datapoints));
        if step <= Duration::ZERO {
            bail!("group {}: interval and -replay.maxDatapointsPerQuery must be positive", Quoted(&self.name));
        }
        let iterations = usize::try_from((options.end - options.start).0 / step.0).unwrap_or(0) + 1;
        println!(
            "\nGroup {}\ninterval: \t{}\nconcurrency: \t {concurrency}\nrequests to make per rule: \t{iterations}\nmax range per request: \t{step}",
            Quoted(&self.name),
            self.interval
        );
        if limit > 0 {
            println!("\nWarning: `limit: {limit}` param has no effect during replay.");
        }
        if concurrency > 1 && !options.rules_delay.is_zero() {
            println!(
                "\nWarning: group concurrency {concurrency} will be ignored since `-replay.rulesDelay` is {:.3} seconds. Set -replay.rulesDelay=0 to enable concurrency for replay.",
                options.rules_delay.as_secs_f64()
            );
            concurrency = 1;
        }
        let replay = Replay { options, step, rw, has_failed: AtomicBool::new(false) };
        let new_bar = |total| (!options.disable_progress_bar).then(|| ProgressBar::new(total));
        if concurrency == 1 {
            let mut total = 0;
            for rule in &rules {
                let bar = new_bar(iterations);
                total += replay.rule_range(rule, bar.as_ref())?;
                if let Some(bar) = bar {
                    bar.finish();
                }
                clock::sleep(options.rules_delay);
            }
            return Ok(total);
        }
        let bar = new_bar(iterations * rules.len());
        let total = sum_concurrently(rules.iter(), concurrency, &AtomicBool::new(false), |rule| {
            replay.rule_range(rule, bar.as_ref())
        });
        if let Some(bar) = bar {
            bar.finish();
        }
        total
    }
}

impl Replay<'_> {
    fn rule_range(&self, rule: &Rule, bar: Option<&ProgressBar>) -> Result<usize> {
        let name = rule.to_string();
        println!("> Rule {} (ID: {})", Quoted(&name), rule.id());
        // The state of an alert depends on the previous evaluation if the rule has a `for`.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/commit/abcb21aa5ee918ba9a4e9cde495dba06e1e9564c
        let is_sequential = matches!(rule, Rule::Alerting(r) if r.settings().for_ > Duration::ZERO);
        let concurrency = if is_sequential {
            1
        } else {
            usize::try_from(self.options.rule_evaluation_concurrency).unwrap_or(1).max(1)
        };
        let ranges = RangeIterator { step: self.step, start: self.options.start, end: self.options.end, iter: 0 };
        sum_concurrently(ranges, concurrency, &self.has_failed, |(start, end)| {
            let n = self.rule(rule, start, end).with_context(|| format!("rule {}", Quoted(&name)))?;
            if let Some(bar) = bar {
                bar.increment();
            }
            Ok(n)
        })
    }

    /// Returns the number of samples.
    fn rule(&self, rule: &Rule, start: Time, end: Time) -> Result<usize> {
        let ctx = Context::new();
        let mut result = Ok(Vec::new());
        for attempt in 1..=self.options.rule_retry_attempts {
            result = rule.exec_range(&ctx, start, end);
            let Err(e) = &result else { break };
            let name = rule.to_string();
            // The datasource is available, but it refuses the query because of its syntax or a limit.
            let status = e.downcast_ref::<ErrorWithStatusCode>().map(|e| e.status_code);
            if matches!(status, Some(400 | 422)) {
                if self.options.continue_with_execution_err {
                    errorf!("rule {}: {:#}", Quoted(&name), e);
                    return Ok(0);
                }
                break;
            }
            errorf!("attempt {} to execute rule {} failed: {:#}", attempt, Quoted(&name), e);
            clock::sleep(std::time::Duration::from_secs(1));
        }
        let mut n = 0;
        for s in result? {
            let samples = s.samples.len();
            self.rw.push(s).context("remote write failure")?;
            n += samples;
        }
        Ok(n)
    }
}
