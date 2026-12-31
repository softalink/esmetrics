//! The periodical evaluation of groups.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow};
use crossbeam_channel::{Receiver, at, select};
use esm_gotemplate::time::{Duration, Time};
use esm_http::url::Values;
use esm_runtime::gofmt::Quoted;
use esm_runtime::metrics::{self, Counter};
use esm_runtime::{clock, errorf, infof};
use esm_util::contextutil::Context;
use parking_lot::Mutex;

use super::flags::{MAX_RESOLVE_DURATION, MAX_START_DELAY, REMOTE_READ_LOOK_BACK, RESEND_DELAY};
use super::group::delay_before_start;
use super::{Group, RemoteReadQuerier, Rule};
use crate::datasource::{Querier, QuerierBuilder, QuerierParams};
use crate::esmalertutil::add_params;
use crate::notifier::{self, Headers};
use crate::remotewrite::{RemoteWriter, TimeSeries};

struct Metrics {
    alerts_fired: Arc<Counter>,
    exec_total: Arc<Counter>,
    exec_errors: Arc<Counter>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| Metrics {
    alerts_fired: metrics::new_counter("vmalert_alerts_fired_total"),
    exec_total: metrics::new_counter("vmalert_execution_total"),
    exec_errors: metrics::new_counter("vmalert_execution_errors_total"),
});

esm_runtime::inventory::submit! {
    metrics::Init(|| {
        LazyLock::force(&METRICS);
    })
}

pub(super) fn alerts_fired() -> &'static Counter {
    &METRICS.alerts_fired
}

static SKIP_RAND_SLEEP: AtomicBool = AtomicBool::new(false);

/// Makes groups start at once.
pub fn skip_rand_sleep_on_group_start(v: bool) {
    SKIP_RAND_SLEEP.store(v, Ordering::Relaxed);
}

/// Go's `time.Ticker`: a tick which wasn't received in time is late, and the next ones are dropped until then.
struct Ticker {
    next: Instant,
    interval: std::time::Duration,
}

impl Ticker {
    fn new(interval: Duration) -> Self {
        // Go panics if the interval isn't positive.
        let interval = interval.to_std().max(std::time::Duration::from_millis(1));
        Self { next: Instant::now() + interval, interval }
    }

    fn tick(&self) -> Receiver<Instant> {
        at(self.next)
    }

    /// Plans the tick after the received one.
    fn advance(&mut self) {
        let late = Instant::now().saturating_duration_since(self.next).as_nanos() / self.interval.as_nanos();
        self.next += self.interval * (u32::try_from(late).unwrap_or(u32::MAX - 1) + 1);
    }
}

/// Cancels the context on drop.
struct CancelOnDrop(Context);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn from_std(d: std::time::Duration) -> Duration {
    Duration(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// After how long an alert counts as resolved unless it is sent again.
pub(super) fn get_resolve_duration(interval: Duration, resend_delay: Duration, max_duration: Duration) -> Duration {
    let resolve = Duration(interval.max(resend_delay).0.saturating_mul(4));
    if max_duration > Duration::ZERO { resolve.min(max_duration) } else { resolve }
}

impl Group {
    /// Evaluates the rules periodically until the group is closed or the context is canceled. The first evaluation
    /// restores the state of the alerts with `rr`.
    pub fn start(&self, ctx: &Context, rw: Option<Arc<dyn RemoteWriter>>, rr: Option<Arc<dyn QuerierBuilder>>) {
        let _finished = CancelOnDrop(self.finished.clone());
        let mut eval_ts = Time::now();
        if !SKIP_RAND_SLEEP.load(Ordering::Relaxed) {
            let max_delay = from_std(MAX_START_DELAY.get());
            let delay = delay_before_start(self.id, self.interval, self.eval_offset, eval_ts, max_delay);
            self.infof(format_args!("will start in {delay}"));
            if !self.sleep_before_start(ctx, delay) {
                return;
            }
            eval_ts = eval_ts + delay;
        }
        self.infof(format_args!("started"));
        let mut eval_ctx = CancelOnDrop(self.new_eval_ctx(ctx));
        // The ticker starts before the first evaluation, so that the timestamps of groups with an offset stay aligned.
        // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/10773
        let mut ticker = Ticker::new(self.interval);
        if let Some(rr) = &rr {
            let querier = |debug| self.remote_read_querier(&**rr, debug);
            self.eval(&eval_ctx.0, eval_ts, rw.as_ref(), Some(&querier));
        } else {
            self.eval(&eval_ctx.0, eval_ts, rw.as_ref(), None);
        }
        loop {
            select! {
                recv(ctx.done()) -> _ => {
                    infof!("group {} (file={}): context cancelled", Quoted(&self.name), Quoted(&self.file));
                    return;
                }
                recv(self.done.done()) -> _ => {
                    infof!("group {} (file={}): received stop signal", Quoted(&self.name), Quoted(&self.file));
                    return;
                }
                recv(self.updates.1) -> new => {
                    let Ok(new) = new else { return };
                    // The previous context has been canceled to interrupt the evaluation.
                    eval_ctx = CancelOnDrop(self.new_eval_ctx(ctx));
                    if self.reload(&new) {
                        self.infof(format_args!("re-started"));
                    }
                }
                recv(ticker.tick()) -> _ => {
                    ticker.advance();
                    eval_ts = self.next_eval_ts(eval_ts);
                    self.eval(&eval_ctx.0, eval_ts, rw.as_ref(), None);
                }
            }
        }
    }

    /// Returns false if the group has to stop.
    fn sleep_before_start(&self, ctx: &Context, delay: Duration) -> bool {
        let timer = at(Instant::now() + delay.to_std());
        loop {
            select! {
                recv(ctx.done()) -> _ => return false,
                recv(self.done.done()) -> _ => return false,
                recv(self.updates.1) -> new => {
                    if new.is_ok_and(|new| self.reload(&new)) {
                        self.infof(format_args!("reload successfully"));
                    }
                }
                recv(timer) -> _ => return true,
            }
        }
    }

    fn new_eval_ctx(&self, ctx: &Context) -> Context {
        let eval_ctx = ctx.child();
        *self.eval_ctx.lock() = Some(eval_ctx.clone());
        eval_ctx
    }

    fn reload(&self, new: &Group) -> bool {
        let result = self.apply(new);
        if let Err(e) = &result {
            errorf!("group {} (file={}): failed to update: {:#}", Quoted(&self.name), Quoted(&self.file), e);
        }
        result.is_ok()
    }

    /// The timestamp of the next evaluation. It follows the wall clock, which may have been adjusted.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/8790#issuecomment-2986541829>
    fn next_eval_ts(&self, eval_ts: Time) -> Time {
        let interval = self.interval.0.max(1);
        let now = Time::now();
        let missed = (now - eval_ts).0 / interval - 1;
        if missed < 0 {
            // The previous evaluation was late, or the clock was set back.
            if let Some(m) = self.metrics() {
                m.iteration_reset.inc();
            }
            return now;
        }
        if missed > 0
            && let Some(m) = self.metrics()
        {
            m.iteration_missed.inc();
        }
        eval_ts + Duration((missed + 1).saturating_mul(interval))
    }

    /// The querier for restoring the alerts. It has to look back for -remoteRead.lookback, for which VictoriaMetrics
    /// has `step` and `max_lookback`, and Prometheus `lookback_delta`.
    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11574>
    fn remote_read_querier(&self, rr: &dyn QuerierBuilder, debug: bool) -> Arc<dyn Querier> {
        let look_back = REMOTE_READ_LOOK_BACK.get();
        let seconds = format!("{}s", look_back.as_secs());
        let mut query_params = Values::default();
        query_params.set("max_lookback", &seconds);
        query_params.set("lookback_delta", &seconds);
        let s = self.settings.read();
        add_params(&mut query_params, &s.params);
        rr.build_with_params(QuerierParams {
            evaluation_interval: self.interval.to_std(),
            query_step: look_back,
            query_params,
            headers: s.headers.clone(),
            debug,
            ..QuerierParams::default()
        })
    }

    fn eval(
        &self,
        ctx: &Context,
        ts: Time,
        rw: Option<&Arc<dyn RemoteWriter>>,
        remote_read: Option<RemoteReadQuerier>,
    ) {
        let (start, start_mono) = (Time::now(), clock::monotonic_nanos());
        if let Some(m) = self.metrics() {
            m.iteration_total.inc();
        }
        let ts = self.adjust_req_timestamp(ts);
        for e in self.exec_rules(ctx, ts, rw.map(|rw| &**rw), remote_read) {
            errorf!("group {} (file={}): {:#}", Quoted(&self.name), Quoted(&self.file), e);
        }
        if let Some(m) = self.metrics() {
            m.iteration_duration.update_duration(start_mono);
        }
        *self.last_evaluation.lock() = start;
    }

    /// Evaluates all the rules once at `ts`. Returns the errors.
    pub fn exec_once(&self, ctx: &Context, rw: Option<&dyn RemoteWriter>, ts: Time) -> Vec<anyhow::Error> {
        self.exec_rules(ctx, ts, rw, None)
    }

    fn exec_rules(
        &self,
        ctx: &Context,
        ts: Time,
        rw: Option<&dyn RemoteWriter>,
        remote_read: Option<RemoteReadQuerier>,
    ) -> Vec<anyhow::Error> {
        let (rules, executor, concurrency) = {
            let s = self.settings.read();
            let resend_delay = from_std(RESEND_DELAY.get());
            let max_resolve = from_std(MAX_RESOLVE_DURATION.get());
            let executor = Executor {
                notifier_headers: s.notifier_headers.clone(),
                rw,
                resolve_duration: get_resolve_duration(self.interval, resend_delay, max_resolve),
                limit: s.limit,
            };
            (s.rules.clone(), executor, usize::try_from(s.concurrency).unwrap_or(1))
        };
        executor.exec_concurrently(ctx, &rules, ts, concurrency, remote_read)
    }
}

/// Executes rules, and passes their results on.
pub(super) struct Executor<'a> {
    pub notifier_headers: Headers,
    pub rw: Option<&'a dyn RemoteWriter>,
    pub resolve_duration: Duration,
    pub limit: i64,
}

impl Executor<'_> {
    /// Returns the errors.
    fn exec_concurrently(
        &self,
        ctx: &Context,
        rules: &[Rule],
        ts: Time,
        concurrency: usize,
        remote_read: Option<RemoteReadQuerier>,
    ) -> Vec<anyhow::Error> {
        let exec = |r: &Rule| self.exec(ctx, r, ts, remote_read).err();
        let workers = concurrency.min(rules.len());
        if workers <= 1 {
            return rules.iter().filter_map(exec).collect();
        }
        let (next, errors) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    while let Some(r) = rules.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let error = exec(r);
                        errors.lock().extend(error);
                    }
                });
            }
        });
        errors.into_inner()
    }

    pub fn exec(&self, ctx: &Context, r: &Rule, ts: Time, remote_read: Option<RemoteReadQuerier>) -> Result<()> {
        METRICS.exec_total.inc();
        let name = r.to_string();
        let name = Quoted(&name);
        let series = match r.exec(ctx, ts, self.limit, remote_read) {
            Ok(series) => series,
            // The context is canceled on a shutdown and on an update of the group.
            Err(_) if ctx.is_canceled() => return Ok(()),
            Err(e) => {
                METRICS.exec_errors.inc();
                return Err(e.context(format!("rule {name}: failed to execute")));
            }
        };
        let mut errors = Vec::new();
        if let Some(rw) = self.rw {
            let push = |s: TimeSeries| rw.push(s).with_context(|| format!("rule {name}: remote write failure"));
            let failed: Vec<anyhow::Error> = series.into_iter().filter_map(|s| push(s).err()).collect();
            // Only the last error is reported.
            errors.extend(failed.into_iter().next_back());
        }
        if let Rule::Alerting(ar) = r {
            let alerts = ar.alerts_to_send(self.resolve_duration, from_std(RESEND_DELAY.get()));
            if !alerts.is_empty() {
                let sent = notifier::send(ctx, &alerts, &self.notifier_headers);
                errors.extend(sent.into_iter().map(|e| e.context(format!("rule {name}: notifier failure"))));
            }
        }
        if errors.is_empty() {
            return Ok(());
        }
        let errors: Vec<String> = errors.iter().map(|e| format!("{e:#}")).collect();
        Err(anyhow!(errors.join("\n")))
    }
}
