//! Cached label indexes must not outlive the cleanups of the labels compressor. The cleanups affect
//! the whole process, so this test has a binary of its own.
use std::sync::Arc;

use parking_lot::Mutex;
use vm_protocol::prompb::{Label, Sample, TimeSeries};
use vm_runtime::clock;
use vm_streamaggr::testutil::{Series, append_cloned, cleanup_labels, series_to_string};
use vm_streamaggr::{Aggregators, PushFunc, load_from_data};

fn load() -> (Aggregators, Arc<Mutex<Vec<Series>>>) {
    let out = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&out);
    let push_func: PushFunc = Arc::new(move |tss| append_cloned(&mut dst.lock(), tss));
    let config = b"- interval: 1h\n  flush_on_shutdown: true\n  outputs: [sum_samples]\n";
    (load_from_data(config, push_func, None, "labels_cache").unwrap(), out)
}

fn push(a: &Aggregators, series: &[[(&str, &str); 2]]) {
    let samples = [Sample { value: 1.0, timestamp: clock::now_millis() }];
    let labels: Vec<Vec<Label>> =
        series.iter().map(|s| s.iter().map(|(n, v)| Label::new(n.as_bytes(), v.as_bytes())).collect()).collect();
    let tss: Vec<TimeSeries> = labels.iter().map(|labels| TimeSeries { labels, samples: &samples }).collect();
    a.push(&tss, &mut Vec::new());
}

fn flushed(a: Aggregators, out: &Mutex<Vec<Series>>) -> String {
    a.must_stop();
    series_to_string(&out.lock())
}

#[test]
fn cached_label_indexes_survive_cleanups() {
    let long = "v".repeat(1000);
    // The labels of the last two series differ only in where the name ends.
    let series: [[(&str, &str); 2]; 4] = [
        [("__name__", "cached"), ("job", "a")],
        [("__name__", "cached"), ("job", &long)],
        [("__name__", "cached"), ("ab", "c")],
        [("__name__", "cached"), ("a", "bc")],
    ];
    let expected = |value: u32| {
        let mut lines: Vec<String> =
            series.iter().map(|[_, (n, v)]| format!("cached:1h_sum_samples{{{n}=\"{v}\"}} {value}\n")).collect();
        lines.sort();
        lines.concat()
    };

    // A label used since the previous cleanup stays, also if its index comes from the cache.
    let (a, out) = load();
    push(&a, &series);
    cleanup_labels();
    push(&a, &series);
    cleanup_labels();
    assert_eq!(flushed(a, &out), expected(2));

    // Unused labels are dropped and their indexes go to other labels, which the cache must notice.
    cleanup_labels();
    cleanup_labels();
    std::thread::scope(|s| {
        s.spawn(|| {
            let (other, _out) = load();
            let names: Vec<String> = (0..20).map(|i| format!("other{i}")).collect();
            let others: Vec<[(&str, &str); 2]> = names.iter().map(|n| [("__name__", n.as_str()), ("x", n)]).collect();
            push(&other, &others);
            other.must_stop();
        });
    });
    let (a, out) = load();
    push(&a, &series);
    assert_eq!(flushed(a, &out), expected(1));
}
