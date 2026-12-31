use std::sync::Once;

use anyhow::Result;
use crossbeam_channel::{Sender, bounded};
use esm_gotemplate::time::Time;
use esm_http::client::Request;
use parking_lot::Mutex;

use super::super::flags::EVALUATION_INTERVAL;
use super::*;
use crate::datasource::{Querier, QuerierParams, QueryResult};
use crate::remotewrite::TimeSeries;
use crate::testutil::expect_error;

fn load(path: &str) -> Result<Vec<GroupConfig>> {
    parse(&[path.to_owned()], Some(notifier::validate_templates), true)
}

/// Tests the start with an empty rules folder.
#[test]
fn manager_empty_rules_dir() {
    let _lock = lock_globals();
    new_manager(None).update(&Context::new(), &load("foo/bar").unwrap(), false).unwrap();
}

/// Tests the concurrent execution of configuration updates.
#[test]
fn manager_update_concurrent() {
    let _lock = lock_globals();
    let (_notifier, _restore) = init_fake_notifier();
    let m = new_manager(None);
    let paths = [
        "config/testdata/dir/rules0-good.rules",
        "config/testdata/dir/rules0-bad.rules",
        "config/testdata/dir/rules1-good.rules",
        "config/testdata/dir/rules1-bad.rules",
        "config/testdata/rules/rules0-good.rules",
        "config/testdata/rules/rules1-good.rules",
        "config/testdata/rules/rules2-good.rules",
    ];
    let _interval = EVALUATION_INTERVAL.change(std::time::Duration::from_millis(1));
    let ctx = Context::new();
    m.start(&ctx, &load(paths[0]).unwrap()).unwrap();

    const WORKERS: usize = 500;
    const ITERATIONS: usize = 10;
    std::thread::scope(|s| {
        for n in 0..WORKERS {
            let (m, ctx, paths) = (&m, &ctx, &paths);
            s.spawn(move || {
                for i in 0..ITERATIONS {
                    // update can fail and this is expected
                    let Ok(cfg) = load(paths[(n * 5 + i * i) % paths.len()]) else { continue };
                    let _ = m.update(ctx, &cfg, false);
                }
            });
        }
    });
    ctx.cancel();
    m.close().unwrap();
}

/// The name, the expression, `for` in seconds, the labels and the annotations.
type WantRule = (&'static str, &'static str, f64, BTreeMap<String, String>, BTreeMap<String, String>);

fn vm_rows() -> WantRule {
    (
        "VMRows",
        "vm_rows > 0",
        10.0,
        strings(&[("label", "bar"), ("host", "{{ $labels.instance }}")]),
        strings(&[("summary", "{{ $value|humanize }}"), ("description", "{{$labels}}")]),
    )
}

/// The groups of `config/testdata/rules/rules0-good.rules`.
fn rules0_groups() -> Vec<(&'static str, Vec<WantRule>)> {
    let conns = (
        "Conns",
        "sum(vm_tcplistener_conns) by(instance) > 1",
        0.0,
        BTreeMap::new(),
        strings(&[
            ("summary", "Too high connection number for {{$labels.instance}}"),
            ("description", "It is {{ $value }} connections for {{$labels.instance}}"),
        ]),
    );
    let always_firing = ("ExampleAlertAlwaysFiring", "sum by(job) (up == 1)", 0.0, BTreeMap::new(), BTreeMap::new());
    vec![("groupGorSingleAlert", vec![vm_rows()]), ("TestGroup", vec![conns, always_firing])]
}

#[track_caller]
fn check_update(init_path: &str, update_path: &str, file: &str, mut want: Vec<(&str, Vec<WantRule>)>) {
    let ctx = Context::new();
    let m = new_manager(None);
    let (_notifier, _restore) = init_fake_notifier();
    m.update(&ctx, &load(init_path).unwrap(), false).unwrap();
    // update can fail and that's expected
    if let Ok(cfg) = load(update_path) {
        let _ = m.update(&ctx, &cfg, false);
    }
    let groups = m.groups();
    assert_eq!(groups.len(), want.len());
    let mut got = Vec::new();
    for (id, g) in groups {
        assert_eq!((id, g.file.as_str(), g.interval()), (g.id(), file, Duration::from_secs(30)));
        assert_eq!(g.kind.to_string(), "prometheus");
        let rules = g.rules();
        assert!(rules.iter().all(|r| matches!(r, Rule::Alerting(_))));
        let rules: Vec<_> = rules
            .iter()
            .map(|r| r.to_api())
            .map(|r| {
                assert_eq!((r.keep_firing_for, r.debug, r.datasource_type.as_str()), (0.0, false, "prometheus"));
                (r.name, r.query, r.duration, r.labels, r.annotations)
            })
            .collect();
        got.push((g.name.clone(), rules));
    }
    let owned = |r: WantRule| (r.0.to_owned(), r.1.to_owned(), r.2, r.3, r.4);
    let mut want: Vec<_> = want
        .drain(..)
        .map(|(name, rules)| (name.to_owned(), rules.into_iter().map(owned).collect::<Vec<_>>()))
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    want.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(got, want);
    ctx.cancel();
    m.close().unwrap();
}

/// Tests sequential configuration updates.
#[test]
fn manager_update_success() {
    let _lock = lock_globals();
    let _interval = EVALUATION_INTERVAL.change(std::time::Duration::from_secs(30));
    let rules0 = "config/testdata/rules/rules0-good.rules";

    // update good rules
    let rules1 = "config/testdata/dir/rules1-good.rules";
    let rule = (
        "VMRows",
        "vm_rows > 0",
        300.0,
        strings(&[("dc", "gcp"), ("label", "bar")]),
        strings(&[("summary", "{{ $value }}"), ("description", "{{$labels}}")]),
    );
    check_update(rules0, rules1, rules1, vec![("duplicatedGroupDiffFiles", vec![rule])]);

    // update good rules from 1 to 2 groups
    check_update("config/testdata/dir/rules/rules1-good.rules", rules0, rules0, rules0_groups());

    // update with one bad rule file
    check_update(rules0, "config/testdata/dir/rules2-bad.rules", rules0, rules0_groups());

    // update empty dir rules from 0 to 2 groups
    check_update("config/testdata/empty/*", rules0, rules0, rules0_groups());
}

#[derive(Default)]
struct RwState {
    is_closed: bool,
    pushed: usize,
    pushed_after_close: usize,
}

/// Counts the series.
#[derive(Clone, Default)]
struct ShutdownRwClient(Arc<Mutex<RwState>>);

impl RemoteWriter for ShutdownRwClient {
    fn push(&self, _s: TimeSeries) -> Result<()> {
        let mut state = self.0.lock();
        if state.is_closed {
            state.pushed_after_close += 1;
        } else {
            state.pushed += 1;
        }
        Ok(())
    }

    fn close(&self) -> Result<()> {
        self.0.lock().is_closed = true;
        Ok(())
    }
}

#[test]
fn manager_update_failure() {
    let _lock = lock_globals();
    let f = |has_notifier: bool, has_rw: bool, cfg: GroupConfig, want: &str| {
        let rw = has_rw.then(|| Arc::new(ShutdownRwClient::default()) as Arc<dyn RemoteWriter>);
        let _restore = has_notifier.then(init_fake_notifier);
        expect_error(new_manager(rw).update(&Context::new(), &[cfg], false), want);
    };

    f(false, false, group("Recording rule only", vec![record("record", "max(up)")]), "contains recording rules");
    f(false, false, group("Alerting rule only", vec![alert("alert", "up > 0")]), "contains alerting rules");
    let rules = vec![alert("alert1", "up > 0"), alert("alert2", "up > 0"), record("record", "max(up)")];
    f(true, false, group("Recording and alerting rules", rules), "contains recording rules");
    let rules = vec![record("record1", "max(up)"), record("record2", "max(up)"), alert("alert", "up > 0")];
    f(false, true, group("Recording and alerting rules", rules), "contains alerting rules");
}

/// Blocks the first query until the context is canceled, and then returns results with a delay.
#[derive(Clone)]
struct ShutdownQuerier {
    querier: FakeQuerier,
    started: Sender<()>,
    once: Arc<Once>,
}

impl Querier for ShutdownQuerier {
    fn query(&self, ctx: &Context, query: &str, ts: Time) -> Result<(QueryResult, Request)> {
        self.once.call_once(|| self.started.send(()).unwrap());
        let _ = ctx.done().recv();
        std::thread::sleep(std::time::Duration::from_millis(100));
        self.querier.query(&Context::new(), query, ts)
    }

    fn query_range(&self, ctx: &Context, query: &str, from: Time, to: Time) -> Result<QueryResult> {
        self.querier.query_range(ctx, query, from, to)
    }
}

impl QuerierBuilder for ShutdownQuerier {
    fn build_with_params(&self, _params: QuerierParams) -> Arc<dyn Querier> {
        Arc::new(self.clone())
    }
}

#[test]
fn manager_close_waits_for_groups_before_rw_close() {
    let _lock = lock_globals();
    let (tx, started) = bounded(1);
    let sq = ShutdownQuerier { querier: FakeQuerier::default(), started: tx, once: Arc::default() };
    sq.querier.add([Metric {
        labels: vec![Label::new("__name__", "up")],
        timestamps: vec![Time::now().unix_secs()],
        values: vec![1.0],
    }]);
    let rw = ShutdownRwClient::default();
    let ctx = Context::new();
    let m = Manager::new(Arc::new(sq), Some(Arc::new(rw.clone())), None, BTreeMap::new());
    m.update(&ctx, &[group("shutdown", vec![record("up:sum", "sum(up)")])], false).unwrap();

    // Go waits for 5 seconds.
    started.recv_timeout(std::time::Duration::from_secs(50)).unwrap();
    // stop vmalert while the rule evaluation is in progress
    ctx.cancel();
    m.close().unwrap();

    let state = rw.0.lock();
    assert_eq!(state.pushed_after_close, 0, "groups must be stopped before closing the remote write client");
    assert!(state.pushed > 0, "the results of the in-progress evaluation must be pushed before the close");
}
