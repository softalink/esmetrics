//! The tests of the integration binary `synctest`.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use esm_streamaggr::synctest::{self, Bubble, EPOCH_NANOS};
use esm_streamaggr::testutil::{Series, append_cloned, must_parse_prom_metrics, series_to_string, views};
use esm_streamaggr::{Deduplicator, Options, PushFunc, load_from_data};
use parking_lot::Mutex;

pub const S: Duration = Duration::from_secs(1);
pub const M: Duration = Duration::from_secs(60);

pub type Case<'f> = dyn FnMut(&[&str], Duration, &str, &str, &str) + 'f;
pub type Times<'a> = &'a [(&'a str, f64)];
pub type IgnoreFirstCase<'f> = dyn FnMut(&str, &[&str], &str, Times) + 'f;
pub type WindowsCase<'f> = dyn FnMut(&str, &[(&str, &str)], &str, Times, u64) + 'f;
pub type SlowCase<'f> = dyn FnMut(&str, bool, Duration, &[&str], &str, Times, u64) + 'f;
pub type DedupSlowCase<'f> = dyn FnMut(bool, Duration, &[&str], &str, &[(&str, &str)], u64, u64) + 'f;
pub type DedupWindowsCase<'f> = dyn FnMut(&[(&str, &str)], &str, &[(&str, &str)], u64) + 'f;

mod dedup_slow_flush;
mod dedup_windows_late;
mod ignore_first;
mod slow_flush;
mod success_1;
mod success_2;
mod success_3;
mod windows_late;

pub fn sprintf(format: &str, arg: &str) -> String {
    format.replacen("%s", arg, 1)
}

/// Nanoseconds of the time of the day `hh:mm:ss` on the fake clock, which starts at
/// 2000-01-01 00:00:00 UTC.
fn at(time_of_day: &str) -> i64 {
    let secs = time_of_day.split(':').fold(0, |acc, x| acc * 60 + x.parse::<i64>().unwrap());
    EPOCH_NANOS + secs * 1_000_000_000
}

fn time_of_day(timestamp_msec: i64) -> String {
    let secs = (timestamp_msec / 1000).rem_euclid(24 * 3600);
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn now_msec() -> i64 {
    esm_runtime::clock::now_millis()
}

fn collect() -> (Arc<Mutex<Vec<Series>>>, PushFunc) {
    let out = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&out);
    (out, Arc::new(move |tss| append_cloned(&mut dst.lock(), tss)))
}

/// The `(time of the day, value)` of every output sample.
fn flush_results(results: &[Series]) -> Vec<(String, f64)> {
    results.iter().flat_map(|ts| &ts.samples).map(|s| (time_of_day(s.timestamp), s.value)).collect()
}

fn assert_results(results: &[Series], expected: Times, context: &str) {
    let got = flush_results(results);
    let got: Vec<(&str, f64)> = got.iter().map(|(t, v)| (t.as_str(), *v)).collect();
    assert_eq!(got, expected, "unexpected results; {context}");
}

#[test]
fn aggregators_success() {
    let mut calls = 0;
    let mut f =
        |input_metrics: &[&str], interval: Duration, output_expected: &str, config: &str, match_idxs_expected: &str| {
            calls += 1;
            let (output, push_func) = collect();
            let mut match_idxs_str = String::new();
            {
                let bubble = Bubble::new();
                let a = load_from_data(config.as_bytes(), push_func, None, "some_alias")
                    .unwrap_or_else(|e| panic!("cannot initialize aggregators: {e:#}"));
                let mut offset_msecs = now_msec();
                let mut match_idxs = Vec::new();
                for metrics in input_metrics {
                    let tss = must_parse_prom_metrics(metrics, offset_msecs);
                    a.push(&views(&tss), &mut match_idxs);
                    match_idxs_str.extend(match_idxs.iter().map(u32::to_string));
                    // Shift by 1ms from the flush border to avoid flaky tests.
                    bubble.sleep(interval + Duration::from_millis(1));
                    offset_msecs += interval.as_millis() as i64;
                }
                a.must_stop();
            }
            assert_eq!(match_idxs_str, match_idxs_expected, "unexpected matchIdxs for {config}");
            assert_eq!(series_to_string(&output.lock()), output_expected, "unexpected output metrics for {config}");
        };
    success_1::cases(&mut f);
    success_2::cases(&mut f);
    success_3::cases(&mut f);
    // Every call of the Go test.
    assert_eq!(calls, 52);
}

#[test]
fn aggregator_slow_flush() {
    // Makes the first non-empty flush take `slow_flush_duration`, pushes `foo{i="N"}` with
    // value N+1 at every time from `push_times`, where N is the index of the time.
    let mut f = |config: &str,
                 align_flush: bool,
                 slow_flush_duration: Duration,
                 push_times: &[&str],
                 stop_time: &str,
                 results_expected: Times,
                 flush_skipped_expected: u64| {
        let context = format!("config={config}, alignFlush={align_flush}, slow={slow_flush_duration:?}");
        let bubble = Bubble::new();
        // With aligned flushes start on the interval boundary, so there is no partial first
        // interval; otherwise off the interval grid like in real usage.
        bubble.sleep_until(at(if align_flush { "00:01:00" } else { "00:00:10" }));

        let results = Arc::new(Mutex::new(Vec::new()));
        let (dst, slow_done) = (Arc::clone(&results), AtomicBool::new(false));
        let push_func: PushFunc = Arc::new(move |tss| {
            append_cloned(&mut dst.lock(), tss);
            // Make only the first non-empty flush slow.
            if !slow_done.swap(true, Ordering::SeqCst) {
                synctest::sleep(slow_flush_duration);
            }
        });
        let opts = Options { no_align_flush_to_interval: !align_flush, ..Default::default() };
        let a = load_from_data(config.as_bytes(), push_func, Some(opts), "some_alias")
            .unwrap_or_else(|e| panic!("cannot initialize aggregators: {e:#}"));
        let mut match_idxs = Vec::new();
        for (i, push_time) in push_times.iter().enumerate() {
            bubble.sleep_until(at(push_time));
            let tss = must_parse_prom_metrics(&format!("foo{{i=\"{i}\"}} {}", i + 1), now_msec());
            a.push(&views(&tss), &mut match_idxs);
        }
        bubble.sleep_until(at(stop_time));
        bubble.wait();

        let (flush_skipped, ignored_old_samples) = a.test_counters(0);
        a.must_stop();

        assert_eq!(ignored_old_samples, 0, "samples dropped as too old; {context}");
        assert_eq!(flush_skipped, flush_skipped_expected, "skipped flushes; {context}");
        assert_results(&results.lock(), results_expected, &context);
    };

    // Both options drop samples older than the current aggregation interval, so the slow flush
    // must not make them drop the samples pushed meanwhile.
    for old_samples_option in ["ignore_old_samples: true", "enable_windows: true"] {
        let config = format!("\n- interval: 1m\n  {old_samples_option}\n  without: [i]\n  outputs: [count_samples]\n");
        let dedup_config = format!(
            "\n- interval: 1m\n  dedup_interval: 30s\n  {old_samples_option}\n  without: [i]\n  outputs: [count_samples]\n"
        );
        let same_series_config =
            format!("\n- interval: 1m\n  {old_samples_option}\n  drop_input_labels: [i]\n  outputs: [count_samples]\n");
        let same_series_dedup_config = format!(
            "\n- interval: 1m\n  dedup_interval: 30s\n  {old_samples_option}\n  drop_input_labels: [i]\n  outputs: [%s]\n"
        );
        slow_flush::cases(&mut f, &config, &dedup_config, &same_series_config, &same_series_dedup_config);
    }
}

#[test]
fn aggregator_ignore_first_intervals() {
    let mut f = |config: &str, push_times: &[&str], stop_time: &str, results_expected: Times| {
        let bubble = Bubble::new();
        // Start on the interval boundary, so there is no partial first interval.
        bubble.sleep_until(at("00:01:00"));

        let (results, push_func) = collect();
        let a = load_from_data(config.as_bytes(), push_func, None, "some_alias")
            .unwrap_or_else(|e| panic!("cannot initialize aggregators: {e:#}"));
        let mut match_idxs = Vec::new();
        for (i, push_time) in push_times.iter().enumerate() {
            bubble.sleep_until(at(push_time));
            let tss = must_parse_prom_metrics(&format!("foo{{i=\"{i}\"}} 1"), now_msec());
            a.push(&views(&tss), &mut match_idxs);
        }
        bubble.sleep_until(at(stop_time));
        bubble.wait();
        a.must_stop();
        assert_results(&results.lock(), results_expected, config);
    };
    ignore_first::cases(&mut f);
}

#[test]
fn aggregator_windows_late_samples() {
    // Every push has a sample `foo{i="N"}` with value 2^N, where N is the index of the push,
    // so sum_samples shows which samples got into every flushed window.
    let mut f = |config: &str,
                 pushes: &[(&str, &str)],
                 stop_time: &str,
                 results_expected: Times,
                 ignored_old_samples_expected: u64| {
        let bubble = Bubble::new();
        bubble.sleep_until(at("00:01:00"));

        let (results, push_func) = collect();
        let a = load_from_data(config.as_bytes(), push_func, None, "some_alias")
            .unwrap_or_else(|e| panic!("cannot initialize aggregators: {e:#}"));
        let mut match_idxs = Vec::new();
        for (i, (push_time, sample_time)) in pushes.iter().enumerate() {
            bubble.sleep_until(at(push_time));
            let s = format!("foo{{i=\"{i}\"}} {}", 1u64 << i);
            let tss = must_parse_prom_metrics(&s, at(sample_time) / 1_000_000);
            a.push(&views(&tss), &mut match_idxs);
        }
        bubble.sleep_until(at(stop_time));
        bubble.wait();
        let (_, ignored_old_samples) = a.test_counters(0);
        a.must_stop();

        assert_eq!(ignored_old_samples, ignored_old_samples_expected, "samples dropped as too old");
        assert_results(&results.lock(), results_expected, stop_time);
    };

    const CONFIG: &str = "
- interval: 1m
  enable_windows: true
  without: [i]
  outputs: [sum_samples]
";
    windows_late::cases(&mut f, CONFIG);
}

/// The `(flush time, sample time)` of the deduplicated samples.
type Flushed = Arc<Mutex<Vec<(String, String)>>>;

/// A push func recording the flushes, whose first call takes `slow_flush_duration`.
fn record(slow_flush_duration: Duration) -> (Flushed, PushFunc) {
    let results = Flushed::default();
    let (dst, slow_done) = (Arc::clone(&results), AtomicBool::new(false));
    let push_func: PushFunc = Arc::new(move |tss| {
        let flush_time = time_of_day(now_msec());
        let mut results = dst.lock();
        for s in tss.iter().flat_map(|ts| ts.samples) {
            results.push((flush_time.clone(), time_of_day(s.timestamp)));
        }
        let is_slow = !slow_done.swap(true, Ordering::SeqCst);
        // Sleep after unlocking, since shards are flushed concurrently, and the fake clock
        // can't advance while other flushes wait for the lock.
        drop(results);
        if is_slow {
            synctest::sleep(slow_flush_duration);
        }
    });
    (results, push_func)
}

fn assert_flushed(results: &Flushed, expected: &[(&str, &str)], context: &str) {
    // Shards are flushed concurrently, so sort the results.
    let mut got = results.lock().clone();
    got.sort();
    let got: Vec<(&str, &str)> = got.iter().map(|(f, s)| (f.as_str(), s.as_str())).collect();
    assert_eq!(got, expected, "unexpected results; {context}");
}

#[test]
fn deduplicator_slow_flush() {
    let mut f = |enable_windows: bool,
                 slow_flush_duration: Duration,
                 push_times: &[&str],
                 stop_time: &str,
                 results_expected: &[(&str, &str)],
                 flush_skipped_expected: u64,
                 dropped_samples_expected: u64| {
        let context = format!("enableWindows={enable_windows}, slow={slow_flush_duration:?}");
        let bubble = Bubble::new();
        let (results, push_func) = record(slow_flush_duration);
        let d = Deduplicator::new(push_func, enable_windows, M, Vec::new(), "some_alias");

        for push_time in push_times {
            bubble.sleep_until(at(push_time));
            d.push(&views(&must_parse_prom_metrics("foo 1", now_msec())));
        }
        bubble.sleep_until(at(stop_time));
        bubble.wait();

        let (flush_skipped, dropped_samples) = d.test_counters();
        d.must_stop();

        assert_eq!(dropped_samples, dropped_samples_expected, "dropped samples; {context}");
        assert_eq!(flush_skipped, flush_skipped_expected, "skipped flushes; {context}");
        assert_flushed(&results, results_expected, &context);
    };

    // The deduplicator doesn't align flushes, so they happen at 00:01:00, 00:02:00, etc.
    for enable_windows in [false, true] {
        dedup_slow_flush::cases(&mut f, enable_windows);
    }
}

#[test]
fn deduplicator_windows_late_samples() {
    let mut f =
        |pushes: &[(&str, &str)], stop_time: &str, results_expected: &[(&str, &str)], dropped_samples_expected: u64| {
            let bubble = Bubble::new();
            let (results, push_func) = record(Duration::ZERO);
            let d = Deduplicator::new(push_func, true, M, Vec::new(), "some_alias");

            for (push_time, sample_time) in pushes {
                bubble.sleep_until(at(push_time));
                d.push(&views(&must_parse_prom_metrics("foo 1", at(sample_time) / 1_000_000)));
            }
            bubble.sleep_until(at(stop_time));
            bubble.wait();
            let (_, dropped_samples) = d.test_counters();
            d.must_stop();

            assert_eq!(dropped_samples, dropped_samples_expected, "dropped samples");
            assert_flushed(&results, results_expected, stop_time);
        };
    dedup_windows_late::cases(&mut f);
}
