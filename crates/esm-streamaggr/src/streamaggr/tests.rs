//! `streamaggr_test.go`, `dedup_test.go` and `deduplicator_test.go`; the `synctest` ones are in
//! `tests/synctest.rs`.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use esm_protocol::prompb::{Label, Sample, TimeSeries};
use esm_runtime::clock;
use esm_runtime::metrics::Set;
use parking_lot::Mutex;

use super::aggregators::{load, redact_path};
use super::cleanup::{MIN_LABELS_CLEANUP_WINDOW, WINDOW_OVERRIDE};
use super::config::parse_configs;
use super::dedup::DedupAggr;
use super::duration::{duration_option, truncate};
use super::flush_lag::FlushLag;
use super::push::Rec;
use super::sched::run_workers;
use super::testutil::{Series, append_cloned, must_parse_prom_metrics, series_to_string, views};
use super::{Aggregators, Deduplicator, Options, PushFunc, load_from_data, load_from_file};

mod cleanup_window;
mod failure;
mod reload;

fn noop() -> PushFunc {
    Arc::new(|_| {})
}

fn collect() -> (Arc<Mutex<Vec<Series>>>, PushFunc) {
    let out = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&out);
    (out, Arc::new(move |tss| append_cloned(&mut dst.lock(), tss)))
}

fn load_prev(data: &str, push_func: PushFunc, prev: Option<&Aggregators>) -> anyhow::Result<Option<Aggregators>> {
    load(data.as_bytes(), "inmemory", push_func, Options::default(), "some_alias", prev)
}

#[test]
fn aggregators_labels_cleanup_window() {
    cleanup_window::cases(&mut |window, config, is_valid| {
        WINDOW_OVERRIDE.set(Some(window));
        match load_from_data(config.as_bytes(), noop(), None, "some_alias") {
            Ok(a) => {
                assert!(is_valid, "expecting an error for window={window:?} and {config}");
                a.must_stop();
            }
            Err(e) => assert!(!is_valid, "unexpected error: {e:#}"),
        }
    });
    WINDOW_OVERRIDE.set(None);
}

#[test]
fn aggregators_failure() {
    failure::cases(&mut |config| {
        let push_func: PushFunc = Arc::new(|_| panic!("push_func shouldn't be called"));
        let result = load_from_data(config.as_bytes(), push_func, None, "some_alias");
        assert!(result.is_err(), "expecting an error for {config}");
    });
}

#[test]
fn aggregators_reload() {
    reload::cases(&mut |prev_config, config, reused_expected| {
        let prev = load_prev(prev_config, noop(), None).unwrap().unwrap();
        let next = load_prev(config, noop(), Some(&prev)).unwrap();
        if next.is_some() {
            prev.must_stop();
        }
        let a = next.as_ref().unwrap_or(&prev);
        let is_in = |list: &Aggregators, x| list.list.iter().any(|y| Arc::ptr_eq(x, y));
        let reused: String = a
            .list
            .iter()
            .map(|aggr| {
                assert!(!aggr.is_stopped(), "unexpected stopped aggregator");
                if is_in(&prev, aggr) { '1' } else { '0' }
            })
            .collect();
        assert_eq!(reused, reused_expected, "unexpected reused aggregators for {config}");
        // The previous aggregators which weren't reused must be stopped.
        if next.is_some() {
            for aggr in &prev.list {
                assert!(is_in(a, aggr) || aggr.is_stopped(), "expecting stopped aggregator");
            }
        }
        a.must_stop();
    });
}

#[test]
fn aggregators_reload_failure() {
    let prev = load_prev("\n- interval: 1m\n  outputs: [max]\n", noop(), None).unwrap().unwrap();
    let config = "\n- interval: 1m\n  outputs: [max]\n- interval: 1m\n  outputs: [unknown]\n";
    assert!(load_prev(config, noop(), Some(&prev)).is_err(), "expecting non-nil error");

    let aggr = Arc::clone(&prev.list[0]);
    assert!(!aggr.is_stopped(), "unexpected stopped aggregator");
    prev.must_stop();
    assert!(aggr.is_stopped(), "expecting stopped aggregator");
}

#[test]
fn aggregators_reload_keeps_state() {
    let (output, push_func) = collect();
    let prev_config = "
- interval: 1h
  flush_on_shutdown: true
  no_align_flush_to_interval: true
  outputs: [sum_samples]
";
    let config = format!(
        "{prev_config}
- interval: 1h
  flush_on_shutdown: true
  no_align_flush_to_interval: true
  outputs: [count_samples]
"
    );
    let prev = load_prev(prev_config, Arc::clone(&push_func), None).unwrap().unwrap();
    let mut match_idxs = Vec::new();
    prev.push(&views(&must_parse_prom_metrics("foo 1\nfoo 2", 0)), &mut match_idxs);

    let a = load_prev(&config, push_func, Some(&prev)).unwrap().unwrap();
    prev.must_stop();
    let got = series_to_string(&output.lock());
    assert_eq!(got, "", "unexpected output after stopping the previous aggregators");

    a.push(&views(&must_parse_prom_metrics("foo 3", 0)), &mut match_idxs);
    a.must_stop();

    let got = series_to_string(&output.lock());
    assert_eq!(got, "foo:1h_count_samples 1\nfoo:1h_sum_samples 6\n");
}

#[test]
fn flush_lag() {
    const INTERVAL: Duration = Duration::from_secs(10);
    let f = |pushes: &[(bool, i64, i64)], delay_expected: Duration| {
        let fl = FlushLag::default();
        for &(has_accepted, accepted, dropped) in pushes {
            fl.update(has_accepted, accepted, dropped);
        }
        assert_eq!(fl.take_flush_delay(INTERVAL), delay_expected, "{pushes:?}");
        // The lags must be reset after take_flush_delay.
        assert_eq!(fl.take_flush_delay(INTERVAL), Duration::ZERO, "after reset: {pushes:?}");
    };
    let s = Duration::from_secs;

    // no pushes
    f(&[], s(0));
    // nothing accepted or dropped
    f(&[(false, 0, 0)], s(0));
    // the max accepted lag is used
    f(&[(true, 1000, 0), (true, 3000, 0), (true, 2000, 0)], s(3));
    // accepted lag wins over dropped lag
    f(&[(true, 1000, 0), (false, 0, 5000)], s(1));
    f(&[(false, 0, 5000), (true, 0, 0)], s(0));
    // dropped lag is used if no samples were accepted
    f(&[(false, 0, 4000), (false, 0, 6000)], s(6));
    // the delay is capped at 90% of the interval
    f(&[(true, 15000, 0)], s(9));
    f(&[(false, 0, 15000)], s(9));
}

#[test]
fn deduplicator() {
    let (result, push_func) = collect();
    let offset_msecs = clock::now_millis() + 60_000;
    let tss = must_parse_prom_metrics(
        r#"
foo{instance="x",job="aaa",pod="sdfd-dfdfdfs",node="aosijjewrerfd",namespace="asdff",container="ohohffd"} 123
bar{instance="x",job="aaa",pod="sdfd-dfdfdfs",node="aosijjewrerfd",namespace="asdff",container="ohohffd"} 34.54
x 8943 1
baz_aaa_aaa_fdd{instance="x",job="aaa",pod="sdfd-dfdfdfs",node="aosijjewrerfd",namespace="asdff",container="ohohffd"} -34.34
x 90984
x 433 1
asfjkldsf{instance="x",job="aaa",pod="sdfd-dfdfdfs",node="aosijjewrerfd",namespace="asdff",container="ohohffd"} 12322
foo{instance="x",job="aaa",pod="sdfd-dfdfdfs",node="aosijjewrerfd",namespace="asdff",container="ohohffd"} 894
baz_aaa_aaa_fdd{instance="x",job="aaa",pod="sdfd-dfdfdfs",node="aosijjewrerfd",namespace="asdff",container="ohohffd"} -2.3
"#,
        offset_msecs,
    );

    let drop_labels = vec!["node".to_owned(), "instance".to_owned()];
    let d = Deduplicator::new(Arc::clone(&push_func), true, Duration::from_secs(3600), drop_labels, "global");
    for _ in 0..10 {
        d.push(&views(&tss));
    }

    d.flush(&push_func);
    d.must_stop();

    let expected = r#"asfjkldsf{container="ohohffd",job="aaa",namespace="asdff",pod="sdfd-dfdfdfs"} 12322
bar{container="ohohffd",job="aaa",namespace="asdff",pod="sdfd-dfdfdfs"} 34.54
baz_aaa_aaa_fdd{container="ohohffd",job="aaa",namespace="asdff",pod="sdfd-dfdfdfs"} -2.3
foo{container="ohohffd",job="aaa",namespace="asdff",pod="sdfd-dfdfdfs"} 894
x 8943
"#;
    assert_eq!(series_to_string(&result.lock()), expected);
}

/// The records of the series `key_<j>` with the value `value(j)`.
fn key_samples(count: usize, value: impl Fn(usize) -> f64) -> (Vec<Rec>, Vec<u8>) {
    let mut keys = Vec::new();
    let recs = (0..count)
        .map(|j| {
            let start = keys.len() as u32;
            keys.extend_from_slice(format!("key_{j}").as_bytes());
            Rec { start, end: keys.len() as u32, value: value(j), timestamp: 0 }
        })
        .collect();
    (recs, keys)
}

fn sample_map(recs: &[Rec], keys: &[u8]) -> BTreeMap<Vec<u8>, (u64, i64)> {
    recs.iter().map(|r| (r.key(keys).to_vec(), (r.value.to_bits(), r.timestamp))).collect()
}

#[test]
fn dedup_aggr_serial() {
    let da = DedupAggr::new(&Set::new(), "");

    const SERIES_COUNT: usize = 100_000;
    let (recs, keys) = key_samples(SERIES_COUNT, |j| j as f64);
    let expected = sample_map(&recs, &keys);
    da.push_samples(&recs, &keys, false);

    let n = da.size_bytes();
    assert!(n <= 5_000_000, "too big state before flush: {n} bytes");
    assert_eq!(da.items_count(), SERIES_COUNT as u64);

    let flushed = Mutex::new(BTreeMap::new());
    da.flush(&|recs, keys| flushed.lock().extend(sample_map(recs, keys)), false);

    assert!(*flushed.lock() == expected, "unexpected samples");
    let n = da.size_bytes();
    assert!(n <= 17_000, "too big state after flush: {n} bytes");
    assert_eq!(da.items_count(), 0);
}

#[test]
fn dedup_aggr_concurrent() {
    const CONCURRENCY: usize = 5;
    const SERIES_COUNT: usize = 10_000;
    let da = DedupAggr::new(&Set::new(), "");

    std::thread::scope(|s| {
        for _ in 0..CONCURRENCY {
            s.spawn(|| {
                for i in 0..10 {
                    let (recs, keys) = key_samples(SERIES_COUNT, |j| (i + j) as f64);
                    da.push_samples(&recs, &keys, false);
                }
            });
        }
    });
}

mod dedup_samples {
    use esm_encoding::decimal::STALE_NAN;

    use super::super::dedup;

    #[test]
    fn deduplicate_samples() {
        let f = |old_t, new_t, old_v: f64, new_v: f64, expected_t, expected_v: f64| {
            assert_eq!(
                dedup::deduplicate_samples(old_t, new_t, old_v, new_v),
                (expected_t, expected_v),
                "oldT={old_t}, newT={new_t}, oldV={old_v}, newV={new_v}"
            );
        };

        f(1000, 2000, 1.0, 2.0, 2000, 2.0);
        f(2000, 1000, 2.0, 1.0, 2000, 2.0);
        f(1000, 1000, 1.0, 2.0, 1000, 2.0);
        f(1000, 1000, 2.0, 1.0, 1000, 2.0);
        f(1000, 1000, 1.0, 1.0, 1000, 1.0);
        f(1000, 1000, 1.0, STALE_NAN, 1000, 1.0);
        f(1000, 1000, STALE_NAN, 2.0, 1000, 2.0);
    }
}

#[test]
fn config_path_secrets_are_hidden() {
    assert_eq!(redact_path("/etc/a?b@c.yml"), "/etc/a?b@c.yml");
    assert_eq!(redact_path("http://user:pw@host:1/c.yml?authKey=k"), "http://xxxxx@host:1/c.yml?xxxxx");
    let path = "http://user:hunter2@127.0.0.1:1/c.yml?authKey=hunter3";
    let Err(e) = load_from_file(path, noop(), None, "global") else { panic!("expecting an error") };
    let e = format!("{e:#}");
    assert!(!e.contains("hunter"), "{e}");
}

#[test]
fn unescaped_delimiters_in_passwords_are_hidden() {
    // An `@` after the first `/`, `?` or `#` may end the userinfo or be a part of what follows, so
    // nothing after the scheme can be shown.
    for url in [
        "http://Us3r:PaSs/ReTp@127.0.0.1:1/x",
        "http://Us3r:PaSs?ReTp@127.0.0.1:1/x",
        "http://Us3r:PaSs#ReTp@127.0.0.1:1/x",
        "http://Us3r:PaSs@Mid/ReTp@127.0.0.1:1/x",
        "http://127.0.0.1:1/x?tok=Us3r@ReTp",
    ] {
        assert_eq!(redact_path(url), "http://xxxxx", "{url}");
        let Err(e) = load_from_file(url, noop(), None, "global") else { panic!("expecting an error for {url}") };
        let e = format!("{e:#}");
        for secret in ["Us3r", "PaSs", "Mid", "ReTp"] {
            assert!(!e.contains(secret), "{e}");
        }
    }
    let url = "http://Us3r:PaSs/ReTp@127.0.0.1:1/x";
    let a = load(b"- interval: 1m\n  outputs: [total]\n", url, noop(), Options::default(), "redact_alias", None)
        .unwrap()
        .unwrap();
    assert_eq!(a.file_path(), "http://xxxxx");
    let mut metrics = String::new();
    esm_runtime::metrics::write_prometheus(&mut metrics);
    let lines: Vec<&str> = metrics.lines().filter(|l| l.contains("redact_alias")).collect();
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|l| l.contains("path=\"http://xxxxx\"") && !l.contains("ReTp")), "{lines:?}");
}

/// The expected results are those of yaml.v2, which Go uses.
#[test]
fn config_merge_keys_like_yaml_v2() {
    let configs = |data: &str| parse_configs(data.as_bytes()).map(|c| c.into_iter().flatten().collect::<Vec<_>>());
    let last = |data: &str| configs(data).unwrap_or_else(|e| panic!("{data}: {e:#}")).pop().unwrap();
    let fields = |data: &str| {
        let c = last(data);
        (c.name, c.interval, c.outputs.join(","))
    };
    let want = |name: &str, interval: &str, outputs: &str| (name.to_owned(), interval.to_owned(), outputs.to_owned());

    let shared = "- &x {interval: 1m, outputs: [last]}\n- <<: *x\n  name: y\n";
    assert_eq!(fields(shared), want("y", "1m", "last"));
    load_from_data(shared.as_bytes(), noop(), None, "some_alias").unwrap();
    assert_eq!(fields("- <<: {name: x}\n  interval: 1m\n"), want("x", "1m", ""));
    // Entries apply in document order.
    assert_eq!(fields("- &x {interval: 1m}\n- interval: 2m\n  <<: *x\n"), want("", "1m", ""));
    assert_eq!(fields("- &x {interval: 1m}\n- <<: *x\n  interval: 2m\n"), want("", "2m", ""));
    assert_eq!(fields("- <<: {name: x, interval: 1m}\n  name:\n"), want("", "1m", ""));
    // Earlier maps of a list take precedence.
    let list = "- &a {interval: 1m}\n- &b {interval: 2m, name: b}\n- <<: [*a, *b]\n";
    assert_eq!(fields(list), want("b", "1m", ""));
    // Nested merges, also in relabel configs.
    let nested = "- &a {interval: 1m}\n- &b {<<: *a, name: b}\n- <<: *b\n";
    assert_eq!(fields(nested), want("b", "1m", ""));
    assert_eq!(fields("- !!merge <<: {name: x}\n"), want("x", "", ""));
    let relabel = "- input_relabel_configs: [&r {action: drop, regex: a}, {<<: *r, regex: b}]\n";
    let merged = "- input_relabel_configs: [{action: drop, regex: a}, {action: drop, regex: b}]\n";
    assert_eq!(format!("{:?}", last(relabel)), format!("{:?}", last(merged)));

    let error = |data: &str| format!("{:#}", configs(data).expect_err(data));
    for data in ["- <<: foo\n", "- <<:\n  interval: 1m\n", "- <<: [[{name: a}]]\n", "- <<: [a]\n"] {
        assert_eq!(error(data), "yaml: map merge requires map or sequence of maps as the value", "{data}");
    }
    let unknown = |field: &str| format!("yaml: unmarshal errors: field {field} not found in type streamaggr.Config");
    assert_eq!(error("- <<: {nope: 1}\n"), unknown("nope"));
    // Only a plain `<<` merges.
    assert_eq!(error("- \"<<\": {name: x}\n"), unknown("<<"));
    assert_eq!(error("- !!str <<: {name: x}\n"), unknown("<<"));
    // Merging into a map, unlike into a struct, mustn't override.
    let labels = "- input_relabel_configs: [{action: graphite, match: a, labels: {<<: {a: b}, a: c}}]\n";
    assert_eq!(error(labels), "yaml: unmarshal errors: key \"a\" already set in map");
    assert!(configs("- name: a\n  \"name\": b\n").is_err(), "a field set twice without a merge");
}

#[test]
fn flush_helpers_are_bounded_process_wide() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let cpus = esm_runtime::cgroup::available_cpus();
    let (live, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let callers = 8;
    let calls_done = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..callers {
            s.spawn(|| {
                let caller = std::thread::current().id();
                run_workers(cpus, || {
                    let helper = std::thread::current().id() != caller;
                    if helper {
                        peak.fetch_max(live.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    if helper {
                        live.fetch_sub(1, Ordering::SeqCst);
                    } else {
                        calls_done.fetch_add(1, Ordering::SeqCst);
                    }
                });
            });
        }
    });
    assert_eq!(calls_done.load(Ordering::SeqCst), callers, "every caller runs the work itself");
    let peak = peak.load(Ordering::SeqCst);
    assert!(peak < cpus, "{peak} helper threads on {cpus} CPUs");
    assert!(peak > 0 || cpus == 1, "no helpers");
}

#[test]
fn go_time() {
    let error = |s| format!("{:#}", duration_option("interval", s).unwrap_err());
    assert_eq!(error("1foo"), r#"cannot parse `interval: "1foo"`: time: unknown unit "foo" in duration "1foo""#);
    assert_eq!(error("10"), r#"cannot parse `interval: "10"`: time: missing unit in duration "10""#);
    assert_eq!(error("x"), r#"cannot parse `interval: "x"`: time: invalid duration "x""#);
    assert_eq!(duration_option("interval", "-5m").unwrap(), Some(-300_000_000_000));
    // `Truncate` counts from the year 1, so 7h steps aren't aligned with the unix epoch.
    let now = 946_684_800 * 1_000_000_000;
    let hour = 3600 * 1_000_000_000;
    assert_eq!((now - truncate(now, 7 * hour)) / hour, 1);
}

#[test]
fn config_is_strict_like_yaml_v2() {
    let load = |config: &str| load_from_data(config.as_bytes(), noop(), None, "some_alias").map(|_| ());
    assert!(load("- interval: 1m\n  interval: 2m\n  outputs: [total]\n").is_err(), "duplicate field");
    assert!(load("- interval: 1m\n  outputs: [total]\n  foobar: null\n").is_err(), "unknown null field");
    load("- interval: 1m\n  outputs: [total]\n  match: null\n  by: null\n  name: 123\n").unwrap();
    load("- interval: 1m\n  outputs: [total]\n  match: foo{bar=\"a, b\"}\n  drop_input_labels: []\n").unwrap();
}

/// Clients choose the timestamps, so nothing may overflow on them. The dev profile checks this.
#[test]
fn extreme_timestamps() {
    let samples = [i64::MIN, -1, 0, i64::MAX].map(|timestamp| Sample { value: 1.0, timestamp });
    let labels = [Label::new("__name__", "foo")];
    let tss = [TimeSeries { labels: &labels, samples: &samples }];
    for options in ["", "  dedup_interval: 1m\n", "  enable_windows: true\n", "  ignore_old_samples: true\n"] {
        let config = format!("- interval: 1h\n  outputs: [total, rate_sum, last]\n{options}");
        let a = load_from_data(config.as_bytes(), noop(), None, "some_alias").unwrap();
        a.push(&tss, &mut Vec::new());
        a.must_stop();
    }
    for enable_windows in [false, true] {
        let d = Deduplicator::new(noop(), enable_windows, Duration::from_secs(3600), Vec::new(), "some_alias");
        d.push(&tss);
        d.must_stop();
    }
}
