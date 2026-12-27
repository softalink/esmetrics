use std::time::Instant;

use vm_gotemplate::time::{RFC3339, parse_rfc3339};
use vm_testutil::with_go_timeout;

use super::eval::{Executor, get_resolve_duration};
use super::flags::RULE_STRIP_FILE_PATH;
use super::group::delay_before_start;
use super::replay::RangeIterator;
use super::*;
use crate::config::{hash_rule, parse_config};
use crate::datasource::faker::FakeQuerierWithDelay;
use crate::notifier::faker::init_fake_notifier;
use crate::remotewrite::{Client, Config, RemoteWriter};

fn std_ms(ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(ms)
}

fn alert(name: &str) -> config::Rule {
    config::Rule { alert: name.to_owned(), ..config::Rule::default() }
}

fn record(name: &str) -> config::Rule {
    config::Rule { record: name.to_owned(), ..config::Rule::default() }
}

fn new_group(cfg: &config::Group) -> Arc<Group> {
    Group::new(cfg, &FakeQuerier::default(), Duration::ZERO, &BTreeMap::new())
}

#[track_caller]
fn check_update(old: config::Group, new: config::Group) {
    let with_ids = |mut g: config::Group| {
        g.rules.iter_mut().for_each(|r| r.id = hash_rule(r));
        g
    };
    let (g, want) = (new_group(&with_ids(old)), new_group(&with_ids(new)));
    g.init();
    g.apply(&want).unwrap();
    let sorted = |g: &Group| {
        let mut rules = g.rules();
        rules.sort_by_key(Rule::id);
        rules
    };
    let (got_rules, want_rules) = (sorted(&g), sorted(&want));
    assert_eq!(got_rules.len(), want_rules.len());
    for (got, want) in got_rules.iter().zip(&want_rules) {
        assert_eq!(got.id(), want.id());
        compare_rules(got, want);
    }
    let (got, want) = (g.settings.read(), want.settings.read());
    assert_eq!(got.debug, want.debug);
    assert_eq!(got.eval_delay, want.eval_delay);
    assert_eq!(got.eval_alignment, want.eval_alignment);
}

fn rules(rules: Vec<config::Rule>) -> config::Group {
    config::Group { rules, ..config::Group::default() }
}

#[test]
fn update_with() {
    let _lock = lock_globals();
    let second = Some(Duration::SECOND);
    let baz = strings(&[("bar", "baz")]);
    let with_expr = |r: config::Rule, expr: &str| config::Rule { expr: expr.to_owned(), ..r };

    // new rule
    check_update(rules(vec![]), rules(vec![alert("bar")]));

    // update alerting rule
    let up = |name: &str| config::Rule { for_: second, labels: baz.clone(), ..with_expr(alert(name), "up > 0") };
    let templates = strings(&[("summary", "{{ $value|humanize }}"), ("description", "{{$labels}}")]);
    check_update(
        rules(vec![config::Rule { annotations: templates, ..up("foo") }, up("bar")]),
        rules(vec![
            config::Rule {
                expr: "up > 10".to_owned(),
                labels: strings(&[("baz", "bar")]),
                annotations: strings(&[("summary", "none")]),
                ..up("foo")
            },
            config::Rule { for_: Some(Duration::from_secs(2)), keep_firing_for: Some(Duration::MINUTE), ..up("bar") },
        ]),
    );

    // update recording rule
    let debug = Some(true);
    check_update(
        rules(vec![config::Rule { labels: baz.clone(), ..with_expr(record("foo"), "max(up)") }]),
        rules(vec![config::Rule { debug, labels: strings(&[("baz", "bar")]), ..with_expr(record("foo"), "min(up)") }]),
    );

    // update debug
    let max = || with_expr(record("foo"), "max(up)");
    let firing = || config::Rule { for_: second, ..with_expr(alert("foo"), "up > 0") };
    check_update(
        rules(vec![max(), config::Rule { debug, ..firing() }]),
        rules(vec![config::Rule { debug, ..max() }, firing()]),
    );

    // empty rule
    check_update(rules(vec![alert("foo"), record("bar")]), rules(vec![]));

    // multiple rules
    check_update(rules(vec![alert("bar"), alert("baz"), alert("foo")]), rules(vec![alert("baz"), record("foo")]));

    // replace rule
    check_update(rules(vec![alert("foo1")]), rules(vec![alert("foo2")]));

    // replace multiple rules
    check_update(
        rules(vec![alert("foo1"), record("foo2"), alert("foo3")]),
        rules(vec![alert("foo3"), alert("foo4"), record("foo5")]),
    );

    let with_debug = |debug: bool, g: config::Group| config::Group { debug, ..g };
    check_update(with_debug(false, rules(vec![])), with_debug(true, rules(vec![])));
    check_update(with_debug(false, rules(vec![alert("foo1")])), with_debug(true, rules(vec![alert("foo1")])));
    check_update(rules(vec![alert("foo1")]), rules(vec![config::Rule { debug, ..alert("foo1") }]));

    // update group evaluation settings
    check_update(
        rules(vec![max()]),
        config::Group {
            eval_delay: Some(Duration::MINUTE),
            eval_alignment: Some(false),
            ..rules(vec![with_expr(record("foo"), "min(up)")])
        },
    );
}

#[test]
fn update_during_rand_sleep() {
    let _lock = lock_globals();
    // enable rand sleep to test group update during sleep
    skip_rand_sleep_on_group_start(false);
    let job_down = |id: u64, expr: &str, l: &[(&str, &str)]| config::Rule {
        id,
        expr: expr.to_owned(),
        labels: strings(l),
        ..alert("jobDown")
    };
    let group = |rules: Vec<config::Rule>| {
        // big interval ensures big enough randSleep during start process
        let interval = Some(Duration(100 * Duration::HOUR.0));
        new_group(&config::Group { name: "test".to_owned(), interval, rules, ..config::Group::default() })
    };
    let g = group(vec![job_down(0, "up==0", &[("foo", "bar")])]);
    g.init();
    std::thread::scope(|s| {
        s.spawn(|| g.start(&Context::new(), None, None));

        let new_expr = "up{job=\"vmagent\"}==0";
        let rule1 = job_down(0, new_expr, &[("foo", "bar")]);
        g.update_with(group(vec![rule1.clone()]));
        std::thread::sleep(std_ms(10));
        let alerting = |i: usize| match &g.rules()[i] {
            Rule::Alerting(r) => r.settings(),
            r => panic!("unexpected rule {r}"),
        };
        assert_eq!(alerting(0).expr, new_expr);

        let rule2 = job_down(1, new_expr, &[("foo", "bar"), ("baz", "qux")]);
        g.update_with(group(vec![rule1, rule2]));
        std::thread::sleep(std_ms(10));
        assert_eq!(g.rules().len(), 2);
        assert_eq!(alerting(1).labels.len(), 2);

        let mut page = String::new();
        vm_runtime::metrics::write_prometheus(&mut page);
        let names = page.lines().filter_map(|l| l.rsplit_once(' ')).map(|(name, _)| name);
        let mut names: Vec<&str> = names.filter(|n| n.contains("jobDown")).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert!(count > 0 && names.len() == count, "{page}");

        g.close();
    });
    skip_rand_sleep_on_group_start(true);
}

const RULES: &str = r#"
groups:
  - name: groupTest
    rules:
      - alert: VMRows
        for: 1ms
        expr: vm_rows > 0
        labels:
          label: bar
          host: "{{ $labels.instance }}"
        annotations:
          summary: "{{ $value }}"
"#;

fn wait_for_iterations(g: &Group, n: u64) {
    let total = || g.metrics().unwrap().iteration_total.get();
    let previous = total();
    // Go waits for 40 intervals of 1ms.
    with_go_timeout(std_ms(1000), || {
        while total() - previous < n {
            std::thread::sleep(std_ms(1));
        }
    });
}

#[test]
fn group_start() {
    let _lock = lock_globals();
    let cfg = &parse_config(RULES.as_bytes()).unwrap()[0];
    let fs = FakeQuerier::default();
    let (notifier, _restore) = init_fake_notifier();
    let g = Group::new(cfg, &fs, Duration::MILLISECOND, &strings(&[("cluster", "east-1")]));

    let metric = |instance: &str| with_labels(&[("instance", instance), ("job", "baz")]);
    let alert = |instance: &str, state: AlertState| {
        let l = strings(&[
            // add external label
            ("cluster", "east-1"),
            // add labels from response
            ("job", "baz"),
            ("instance", instance),
            // add rule labels
            ("label", "bar"),
            ("host", instance),
            // add service labels
            (ALERT_NAME_LABEL, "VMRows"),
            (ALERT_GROUP_NAME_LABEL, "groupTest"),
        ]);
        (hash(&l), "VMRows".to_owned(), state, 1.0, strings(&[("summary", "1")]), l)
    };
    let check_alerts = |mut want: Vec<_>| {
        let mut got: Vec<_> =
            notifier.alerts().into_iter().map(|a| (a.id, a.name, a.state, a.value, a.annotations, a.labels)).collect();
        got.sort_by_key(|a| a.0);
        want.sort_by_key(|a: &(u64, String, AlertState, f64, BTreeMap<_, _>, BTreeMap<_, _>)| a.0);
        assert_eq!(got, want);
    };

    fs.add([metric("foo"), metric("bar")]);
    g.init();
    std::thread::scope(|s| {
        s.spawn(|| g.start(&Context::new(), None, Some(Arc::new(fs.clone()))));

        // wait for multiple evaluation iterations
        wait_for_iterations(&g, 4);
        check_alerts(vec![alert("foo", AlertState::Firing), alert("bar", AlertState::Firing)]);
        assert!(notifier.counter() >= 4, "{}", notifier.counter());

        // reset previous data
        fs.reset();
        // and set only one datapoint for response
        fs.add([metric("foo")]);

        // wait for multiple evaluation iterations
        wait_for_iterations(&g, 4);
        check_alerts(vec![alert("foo", AlertState::Firing), alert("bar", AlertState::Inactive)]);
        g.close();
    });
}

#[test]
fn get_resolve_duration_test() {
    let f = |interval: i64, max: i64, resend_delay: i64, want: i64| {
        let minutes = |n: i64| Duration(n * Duration::MINUTE.0);
        assert_eq!(get_resolve_duration(minutes(interval), minutes(resend_delay), minutes(max)), minutes(want));
    };

    f(0, 0, 0, 0);
    f(1, 0, 0, 4);
    f(1, 0, 2, 8);
    f(1, 4, 4, 4);
    f(2, 1, 2, 1);
    f(1, 2, 1, 2);
    f(2, 0, 1, 8);
}

fn executor(rw: Option<&dyn RemoteWriter>) -> Executor<'_> {
    Executor { notifier_headers: BTreeMap::new(), rw, resolve_duration: Duration::ZERO, limit: 10 }
}

fn foo_querier() -> FakeQuerier {
    let fq = FakeQuerier::default();
    fq.add([with_values(&[1.0], &[("__name__", "foo"), ("job", "bar")])]);
    fq
}

#[test]
fn faulty_notifier() {
    let _lock = lock_globals();
    let r = alerting_rule("instant", "", Settings { q: Arc::new(foo_querier()), ..settings() });
    let (notifier, _restore) = init_fake_notifier();
    with_go_timeout(std_ms(2500), || {
        executor(None).exec(&Context::new(), &Rule::Alerting(r), Time::now(), None).unwrap();
    });
    assert!(notifier.counter() > 0);
}

#[test]
fn faulty_rw() {
    let _lock = lock_globals();
    let r = Rule::Recording(recording_rule("test", "", &[], &foo_querier(), false));
    let config = Config { addr: "http://localhost".to_owned(), concurrency: 1, ..Config::default() };
    let rw = Client::new(&Context::new(), config).unwrap();
    // Go uses a client which isn't initialized.
    rw.close().unwrap();
    assert!(executor(Some(&rw)).exec(&Context::new(), &r, Time::now(), None).is_err());
}

#[test]
fn close_with_eval_interruption() {
    let _lock = lock_globals();
    let cfg = &parse_config(RULES.as_bytes()).unwrap()[0];
    let delay = std_ms(20_000);
    let fq = FakeQuerierWithDelay { delay, ..FakeQuerierWithDelay::default() };
    let g = Group::new(cfg, &fq, Duration::MILLISECOND, &BTreeMap::new());
    g.init();
    std::thread::scope(|s| {
        s.spawn(|| g.start(&Context::new(), None, None));
        std::thread::sleep(std_ms(20));
        // Go has 10 times shorter times.
        let start = Instant::now();
        g.close();
        assert!(start.elapsed() < delay / 2);
    });
}

fn time(s: &str) -> Time {
    parse_rfc3339(RFC3339, s).unwrap()
}

#[test]
fn group_start_delay() {
    // interval of 5min and key generate a static delay of 30s
    let id = u64::MAX / 10;
    let minutes = |n: i64| Duration(n * Duration::MINUTE.0);
    let f = |offset: Option<Duration>, max_delay: Duration, at: &str, want: &str| {
        let at = time(&format!("2023-01-01T{at}+00:00"));
        let start = at + delay_before_start(id, minutes(5), offset, at, max_delay);
        assert_eq!(start, time(&format!("2023-01-01T{want}+00:00")));
    };

    // test group without offset
    f(None, minutes(5), "00:00:00.000", "00:00:30.000");
    f(None, minutes(5), "00:00:00.999", "00:00:30.000");
    f(None, minutes(5), "00:00:29.000", "00:00:30.000");
    f(None, minutes(5), "00:00:31.000", "00:05:30.000");

    // test group with offset, and with negative offset -2min, which is equivalent to 3min offset for 5min interval
    for offset in [minutes(3), minutes(-2)] {
        f(Some(offset), minutes(5), "00:00:15.000", "00:03:00.000");
        f(Some(offset), minutes(5), "00:01:00.000", "00:03:00.000");
        f(Some(offset), minutes(5), "00:03:30.000", "00:08:00.000");
        f(Some(offset), minutes(5), "00:08:00.000", "00:08:00.000");
    }

    // test group with maxDelay, and offset disabled
    f(None, minutes(1), "00:00:00.000", "00:00:06.000");
    f(None, minutes(1), "00:00:01.000", "00:00:06.000");
    f(None, minutes(1), "00:00:06.100", "00:01:06.000");
    f(None, minutes(1), "00:00:11.000", "00:01:06.000");

    // Go panics without a delay.
    f(None, Duration::ZERO, "00:00:11.000", "00:00:11.000");
}

#[test]
fn get_prometheus_req_timestamp() {
    let _lock = lock_globals();
    let f = |g: config::Group, ts: &str, want: &str| {
        let day = |t: &str| time(&format!("2023-08-28T{t}+00:00"));
        assert_eq!(new_group(&g).adjust_req_timestamp(day(ts)), day(want));
    };
    let hour = || config::Group { interval: Some(Duration::HOUR), ..config::Group::default() };
    let eval_delay = Some(Duration::MINUTE);

    // with query align + default evalDelay
    f(hour(), "11:11:00", "11:00:00");

    // without query align + default evalDelay
    f(config::Group { eval_alignment: Some(false), ..hour() }, "11:11:00", "11:10:30");

    // with eval_offset
    f(config::Group { eval_offset: Some(Duration(30 * Duration::MINUTE.0)), ..hour() }, "11:30:00", "11:30:00");

    // 1h interval with eval_delay
    f(config::Group { eval_delay, ..hour() }, "11:41:00", "11:00:00");

    // 1m interval with eval_delay
    f(config::Group { eval_delay, interval: Some(Duration::MINUTE), ..hour() }, "11:41:13", "11:40:00");

    // disable alignment with eval_delay
    f(config::Group { eval_delay, eval_alignment: Some(false), ..hour() }, "11:41:00", "11:40:00");
}

#[test]
fn range_iterator() {
    let f = |start: &str, end: &str, step: Duration, want: &[(&str, &str)]| {
        let day = |t: &str| time(&format!("2021-01-01T{t}.000Z"));
        let got: Vec<_> = RangeIterator { start: day(start), end: day(end), step, iter: 0 }.collect();
        let want: Vec<_> = want.iter().map(|(s, e)| (day(s), day(e))).collect();
        assert_eq!(got, want);
    };

    f(
        "12:00:00",
        "12:30:00",
        Duration(5 * Duration::MINUTE.0),
        &[
            ("12:00:00", "12:05:00"),
            ("12:05:00", "12:10:00"),
            ("12:10:00", "12:15:00"),
            ("12:15:00", "12:20:00"),
            ("12:20:00", "12:25:00"),
            ("12:25:00", "12:30:00"),
        ],
    );

    // Go's test lists also the range from 12:30 to 12:30, but it doesn't check that the iterator returns all of them.
    f("12:00:00", "12:30:00", Duration(45 * Duration::MINUTE.0), &[("12:00:00", "12:30:00")]);

    f(
        "12:00:12",
        "12:00:17",
        Duration::SECOND,
        &[
            ("12:00:12", "12:00:13"),
            ("12:00:13", "12:00:14"),
            ("12:00:14", "12:00:15"),
            ("12:00:15", "12:00:16"),
            ("12:00:16", "12:00:17"),
        ],
    );
}

#[test]
fn rule_strip_file_path() {
    let _lock = lock_globals();
    let cfg = config::Group {
        name: "group".to_owned(),
        file: "/var/local/test/rules.yaml".to_owned(),
        kind: config::Type::raw("prometheus"),
        concurrency: 1,
        rules: vec![alert("alert"), config::Rule { id: 1, ..record("record") }],
        ..config::Group::default()
    };
    let check = |want: &str| {
        let g = Group::new(&cfg, &FakeQuerier::default(), Duration::MINUTE, &BTreeMap::new());
        let want = want.replace("ID", &g.id().to_string());
        assert_eq!(g.file, want);
        for r in g.rules() {
            assert_eq!(r.to_api().file, want);
        }
        g.id()
    };
    let id = check("/var/local/test/rules.yaml");
    let _flag = RULE_STRIP_FILE_PATH.change(true);
    assert_eq!(check("ID/rules.yaml"), id);
}

/// The file is shown in logs, metrics and the API.
#[test]
fn urls_of_files_hide_credentials() {
    let cfg = |file: &str| config::Group { name: "g".to_owned(), file: file.to_owned(), ..config::Group::default() };
    let new = |file: &str| Group::new(&cfg(file), &FakeQuerier::default(), Duration::MINUTE, &strings(&[]));
    let g = new("http://user:PASS1@host/rules.yml?token=PASS2");
    assert_eq!(g.file, "http://xxxxx@host/rules.yml?token=secret");
    assert_ne!(g.id(), new(&g.file).id());
}
