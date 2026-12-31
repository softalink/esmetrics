use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use esm_protocol::prommetadata;
use esm_protocol::prompb::{Label, MetricType, Sample, WriteRequest};
use esm_protocol::promrelabel::sort_labels;
use esm_protocol::promutil::Labels;
use esm_protocol::protoparser::prometheus::{Rows, must_parse_prom_metrics};
use esm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use esm_runtime::gofmt::format_g;
use parking_lot::Mutex;

use super::scrapework_tables::scrape_internal_success;
use crate::ScrapeWork;
use crate::scrapework::{PushDataFn, ReadDataFn, ScrapeWorker, WriteRequestCtx, scrape_internal};
use crate::targetstatus::tsm_global;

pub(super) type ExpectedMetadata<'a> = &'a [(MetricType, &'a str, &'a str)];

/// The metadata flag and the unmarshal workers are process-wide.
pub(super) static PROCESS_STATE: Mutex<()> = Mutex::new(());

struct Workers;

impl Workers {
    fn start() -> Workers {
        start_unmarshal_workers();
        Workers
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        stop_unmarshal_workers();
    }
}

struct Metadata(bool);

impl Metadata {
    fn enable() -> Metadata {
        Metadata(prommetadata::set_enabled(true))
    }
}

impl Drop for Metadata {
    fn drop(&mut self) {
        prommetadata::set_enabled(self.0);
    }
}

fn reads(data: Vec<u8>, gzipped: bool, calls: Arc<AtomicUsize>) -> ReadDataFn {
    Box::new(move |dst| {
        calls.fetch_add(1, Ordering::SeqCst);
        dst.must_write(&data);
        Ok(gzipped)
    })
}

fn discard() -> PushDataFn {
    Arc::new(|_, _: &WriteRequest| {})
}

/// A registered worker which unregisters itself.
struct Registered(Arc<ScrapeWorker>);

impl Registered {
    fn new(cfg: ScrapeWork, read: ReadDataFn, push: PushDataFn) -> Registered {
        let sw = ScrapeWorker::new(Arc::new(cfg), "test", read, push);
        tsm_global().register(&sw);
        Registered(sw)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        tsm_global().unregister(&self.0);
    }
}

type Series = BTreeMap<String, String>;

fn series_to_string(labels: &[Label], sample: Sample) -> String {
    let mut labels = labels.to_vec();
    sort_labels(&mut labels);
    let labels: Vec<String> = labels
        .iter()
        .map(|l| format!("{}={:?}", String::from_utf8_lossy(&l.name), String::from_utf8_lossy(&l.value)))
        .collect();
    format!("{{{}}} {} {}", labels.join(","), format_g(sample.value), sample.timestamp)
}

fn add_series(m: &mut Series, labels: &[Label], samples: &[Sample]) {
    assert!(!labels.is_empty(), "unexpected empty labels");
    assert_eq!(samples.len(), 1, "unexpected number of samples");
    assert_eq!(&*labels[0].name, b"__name__", "unexpected first label");
    let name = String::from_utf8_lossy(&labels[0].value).into_owned();
    let mut sample = samples[0];
    // It is not deterministic.
    if name == "scrape_duration_seconds" {
        sample.value = 0.0;
    }
    m.insert(name, series_to_string(labels, sample));
}

fn parse_data(data: &str) -> Vec<(Vec<Label<'static>>, Vec<Sample>)> {
    must_parse_prom_metrics(data, 0)
}

fn expected_map(series: &[(Vec<Label<'static>>, Vec<Sample>)]) -> Series {
    let mut m = Series::new();
    for (labels, samples) in series {
        add_series(&mut m, labels, samples);
    }
    m
}

fn pushed_map(wr: &WriteRequest) -> Series {
    let mut m = Series::new();
    for ts in wr.timeseries() {
        add_series(&mut m, ts.labels, ts.samples);
    }
    m
}

fn owned_metadata(wr: &WriteRequest) -> Vec<(MetricType, String, String)> {
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    wr.metadata.iter().map(|m| (m.metric_type, s(&m.metric_family_name), s(&m.help))).collect()
}

/// Scrapes `data` once and checks what is pushed, over all the pushes.
#[track_caller]
pub(super) fn check_scrape(
    stream_parse: bool,
    data: &str,
    mut cfg: ScrapeWork,
    expected: &str,
    expected_metadata: ExpectedMetadata,
) {
    struct Pending {
        series: Vec<(Vec<Label<'static>>, Vec<Sample>)>,
        metadata: Vec<(MetricType, String, String)>,
        calls: usize,
        errors: Vec<String>,
    }
    let pending = Arc::new(Mutex::new(Pending {
        series: parse_data(expected),
        metadata: expected_metadata.iter().map(|(t, n, h)| (*t, (*n).to_owned(), (*h).to_owned())).collect(),
        calls: 0,
        errors: Vec::new(),
    }));
    let p = Arc::clone(&pending);
    let push: PushDataFn = Arc::new(move |_, wr: &WriteRequest| {
        let mut p = p.lock();
        p.calls += 1;
        let n = wr.timeseries().len();
        if n > p.series.len() {
            p.errors.push(format!("too many time series obtained: {:?}", pushed_map(wr)));
            return;
        }
        let want: Vec<_> = p.series.drain(..n).collect();
        let (got, want) = (pushed_map(wr), expected_map(&want));
        if got != want {
            p.errors.push(format!("unexpected data pushed;\ngot\n{got:#?}\nwant\n{want:#?}"));
            return;
        }
        let mut got = owned_metadata(wr);
        let n = got.len().min(p.metadata.len());
        let mut want: Vec<_> = p.metadata.drain(..n).collect();
        got.sort_by(|a, b| a.1.cmp(&b.1));
        want.sort_by(|a, b| a.1.cmp(&b.1));
        if wr.metadata.iter().any(|m| !m.unit.is_empty()) {
            p.errors.push("unexpected metadata unit".to_owned());
        }
        if got != want {
            p.errors.push(format!("unexpected metadata pushed: got {got:?} want {want:?}"));
        }
    });

    cfg.max_scrape_size = super::config::max_scrape_size();
    let _workers = stream_parse.then(Workers::start);
    let calls = Arc::new(AtomicUsize::new(0));
    let sw = Registered::new(cfg, reads(data.as_bytes().to_vec(), false, Arc::clone(&calls)), push);
    if let Err(e) = scrape_internal(&sw.0, 123_000, 123_000) {
        let e = format!("{e:#}");
        assert!(e.contains("sample_limit") || e.contains("label_limit"), "unexpected error: {e}");
    }
    let p = pending.lock();
    assert!(p.errors.is_empty(), "{:?}\ndata:{data}", p.errors);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "unexpected number of readData calls");
    assert!(p.calls > 0, "missing pushData calls");
    assert!(p.series.is_empty(), "{} series weren't pushed; data:{data}", p.series.len());
    assert!(p.metadata.is_empty(), "{} metadata weren't pushed", p.metadata.len());
}

#[track_caller]
pub(super) fn add_row_no_relabeling(row: &str, cfg: ScrapeWork, expected: &str) {
    let mut scratch = Vec::new();
    let mut rows = Rows::default();
    rows.unmarshal_with_err_logger(row.as_bytes(), &mut scratch, Some(&|s: &str| panic!("{s}")));
    assert_eq!(rows.len(), 1);
    let mut wc = WriteRequestCtx::default();
    let r = rows.iter().next().unwrap();
    wc.add_row(&cfg, &r, r.timestamp, false).unwrap();
    assert_eq!(pushed_map(wc.write_request()), expected_map(&parse_data(expected)), "{row}");
}

#[test]
fn is_auto_metric() {
    let f = |metric: &str, expected: bool| {
        assert_eq!(crate::scrapework::is_auto_metric(metric.as_bytes()), expected, "{metric}");
    };
    f("up", true);
    f("scrape_duration_seconds", true);
    f("scrape_response_size_bytes", true);
    f("scrape_samples_limit", true);
    f("scrape_samples_post_metric_relabeling", true);
    f("scrape_samples_scraped", true);
    f("scrape_series_added", true);
    f("scrape_series_current", true);
    f("scrape_series_limit_samples_dropped", true);
    f("scrape_series_limit", true);
    f("scrape_labels_limit", true);
    f("scrape_timeout_seconds", true);

    f("foobar", false);
    f("exported_up", false);
    f("upx", false);
}

#[test]
fn append_extra_labels() {
    let f = |source: &str, extra: &str, honor_labels: bool, expected: &str| {
        let mut labels = Labels::must_from_string(source).labels;
        let extra = Labels::must_from_string(extra).labels;
        crate::scrapework::append_extra_labels(&mut labels, &extra, 0, honor_labels);
        assert_eq!(Labels { labels }.to_string(), expected);
    };
    f("{}", "{}", true, "{}");
    f("{}", "{}", false, "{}");
    f("foo", "{}", true, r#"{__name__="foo"}"#);
    f("foo", "{}", false, r#"{__name__="foo"}"#);
    f("foo", "bar", true, r#"{__name__="foo"}"#);
    f("foo", "bar", false, r#"{exported___name__="foo",__name__="bar"}"#);
    f(r#"{a="b"}"#, r#"{c="d"}"#, true, r#"{a="b",c="d"}"#);
    f(r#"{a="b"}"#, r#"{c="d"}"#, false, r#"{a="b",c="d"}"#);
    f(r#"{a="b"}"#, r#"{a="d"}"#, true, r#"{a="b"}"#);
    f(r#"{a="b"}"#, r#"{a="d"}"#, false, r#"{exported_a="b",a="d"}"#);
    f(r#"{a="b",exported_a="x"}"#, r#"{a="d"}"#, true, r#"{a="b",exported_a="x"}"#);
    f(r#"{a="b",exported_a="x"}"#, r#"{a="d"}"#, false, r#"{exported_a="b",exported_exported_a="x",a="d"}"#);
    f(r#"{a="b"}"#, r#"{a="d",exported_a="x"}"#, true, r#"{a="b",exported_a="x"}"#);
    f(r#"{a="b"}"#, r#"{a="d",exported_a="x"}"#, false, r#"{exported_exported_a="b",a="d",exported_a="x"}"#);
    f(r#"{foo="a",exported_foo="b"}"#, r#"{exported_foo="c"}"#, true, r#"{foo="a",exported_foo="b"}"#);
    f(
        r#"{foo="a",exported_foo="b"}"#,
        r#"{exported_foo="c"}"#,
        false,
        r#"{foo="a",exported_exported_foo="b",exported_foo="c"}"#,
    );
    f(r#"{foo="a",exported_foo="b"}"#, r#"{exported_foo="c",bar="x"}"#, true, r#"{foo="a",exported_foo="b",bar="x"}"#);
    f(
        r#"{foo="a",exported_foo="b"}"#,
        r#"{exported_foo="c",bar="x"}"#,
        false,
        r#"{foo="a",exported_exported_foo="b",exported_foo="c",bar="x"}"#,
    );
    f(r#"{foo="a",exported_foo="b"}"#, r#"{exported_foo="c",foo="d"}"#, true, r#"{foo="a",exported_foo="b"}"#);
    f(
        r#"{foo="a",exported_foo="b"}"#,
        r#"{exported_foo="c",foo="d"}"#,
        false,
        r#"{exported_foo="a",exported_exported_foo="b",exported_foo="c",foo="d"}"#,
    );
}

fn timeout_42() -> std::time::Duration {
    std::time::Duration::from_secs(42)
}

#[test]
fn scrape_work_scrape_internal_failure() {
    let expected = expected_map(&parse_data(
        "
		up 0 123
		scrape_samples_scraped 0 123
		scrape_response_size_bytes 0 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 0 123
		scrape_series_added 0 123
		scrape_timeout_seconds 42 123
",
    ));
    let read_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&read_calls);
    let read: ReadDataFn = Box::new(move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("error when reading data")
    });
    let pushed = Arc::new(Mutex::new(Vec::new()));
    let dst = Arc::clone(&pushed);
    let push: PushDataFn = Arc::new(move |_, wr: &WriteRequest| {
        dst.lock().push((pushed_map(wr), wr.metadata.len()));
    });
    let sw = Registered::new(ScrapeWork { scrape_timeout: timeout_42(), ..ScrapeWork::default() }, read, push);
    assert!(scrape_internal(&sw.0, 123_000, 123_000).is_err());
    assert_eq!(read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(*pushed.lock(), [(expected, 0)]);
}

#[test]
fn scrape_work_parse_errors_count() {
    let _state = PROCESS_STATE.lock();
    let f = |stream_parse: bool| {
        const BAD_LINES: i64 = 5;
        let mut data = String::from("foo 1\n");
        for i in 0..BAD_LINES {
            data.push_str(&format!("bad_metric_{i}{{\n"));
        }
        let cfg = ScrapeWork {
            stream_parse,
            scrape_timeout: timeout_42(),
            max_scrape_size: super::config::max_scrape_size(),
            ..ScrapeWork::default()
        };
        let _workers = stream_parse.then(Workers::start);
        let sw = Registered::new(cfg, reads(data.into_bytes(), false, Arc::default()), discard());
        // The counter must be reset on every scrape instead of accumulating across scrapes.
        let mut timestamp = 123_000;
        for i in 0..3 {
            scrape_internal(&sw.0, timestamp, timestamp).unwrap();
            let n = sw.0.target.parse_errors_count.load(Ordering::SeqCst);
            assert_eq!(n, BAD_LINES, "after scrape #{i}");
            timestamp += 10_000;
        }
    };

    // one-shot mode
    f(false);

    // stream mode
    f(true);
}

/// Parsing, relabeling, the limits and the auto metrics, in both modes.
#[test]
fn scrape_work_scrape_internal_success() {
    let _state = PROCESS_STATE.lock();
    let _metadata = Metadata::enable();
    scrape_internal_success(false);
    scrape_internal_success(true);
}

#[test]
fn scrape_work_scrape_internal_stream_concurrency() {
    let _state = PROCESS_STATE.lock();
    let _metadata = Metadata::enable();
    let f = |data: String, series_limit: i64, push_calls: usize, series: i64, delta: i64, metadata: usize| {
        let cfg = ScrapeWork {
            stream_parse: true,
            scrape_timeout: timeout_42(),
            series_limit,
            max_scrape_size: super::config::max_scrape_size(),
            ..ScrapeWork::default()
        };
        let pushed = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)]);
        let p = Arc::clone(&pushed);
        let push: PushDataFn = Arc::new(move |_, wr: &WriteRequest| {
            p[0].fetch_add(1, Ordering::SeqCst);
            p[1].fetch_add(wr.timeseries().len(), Ordering::SeqCst);
            p[2].fetch_add(wr.metadata.len(), Ordering::SeqCst);
        });
        let _workers = Workers::start();
        let calls = Arc::new(AtomicUsize::new(0));
        let sw = Registered::new(cfg, reads(data.into_bytes(), false, Arc::clone(&calls)), push);
        if let Err(e) = scrape_internal(&sw.0, 123_000, 123_000) {
            assert!(format!("{e:#}").contains("sample_limit"), "unexpected error: {e:#}");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(pushed[0].load(Ordering::SeqCst), push_calls, "pushData calls");
        // The series limiter is a bloom filter, which may slightly overflow.
        let got = pushed[1].load(Ordering::SeqCst) as i64;
        assert!((got - delta..got + delta + 1).contains(&series), "pushed series: got {got}, want {series}");
        assert_eq!(pushed[2].load(Ordering::SeqCst), metadata, "pushed metadata");
    };
    let generate_scrape = |n: usize| {
        let mut w = String::new();
        for i in 0..n {
            w.push_str(&format!("fooooo_{i} 1\n"));
            if i % 100 == 0 {
                w.push_str(&format!("# HELP fooooo_{i} This is a test\n"));
            }
        }
        w
    };

    // process one series: one batch of data, plus auto metrics pushed
    f(generate_scrape(1), 0, 2, 8, 0, 1);

    // process 5k series: two batch of data, plus auto metrics pushed
    f(generate_scrape(5000), 0, 3, 5007, 0, 50);

    // process 1M series: 246 batches of data, plus auto metrics pushed
    f(generate_scrape(1_000_000), 0, 272, 1_000_007, 0, 10_000);

    // process 5k series: two batch of data, plus auto metrics pushed, with series limiters applied
    f(generate_scrape(5000), 4000, 3, 4012, 2, 50);
}

#[test]
fn scrape_work_scrape_internal_with_max_scrape_size() {
    let origin = "
		up 0 123
		scrape_samples_scraped 0 123
		scrape_response_size_bytes 0 123
		scrape_duration_seconds 0 123
		scrape_samples_post_metric_relabeling 0 123
		scrape_series_added 0 123
		scrape_timeout_seconds 42 123
";
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(origin.as_bytes()).unwrap();
    let compressed = gz.finish().unwrap();
    let worker = |max_scrape_size: usize| {
        let cfg = ScrapeWork { max_scrape_size: max_scrape_size as i64, ..ScrapeWork::default() };
        Registered::new(cfg, reads(compressed.clone(), true, Arc::default()), discard())
    };

    // case 1: The size of origin data exceeds MaxScrapeSize
    // The MaxScrapeSize check should be applied to the origin data size rather than compressed data size. So this scrape should fail.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/9481 for more details.
    let sw = worker(origin.len() - 1);
    let err = scrape_internal(&sw.0, 123_000, 123_000).expect_err("expecting a failure due to MaxScrapeSize");
    assert!(format!("{err:#}").contains("exceeds -promscrape.maxScrapeSize"), "{err:#}");

    // case 2: The size of origin data doesn't exceed MaxScrapeSize
    let sw = worker(origin.len() + 1);
    scrape_internal(&sw.0, 123_000, 123_000).expect("expecting a successful scrape");
}

#[test]
fn send_stale_series() {
    let _state = PROCESS_STATE.lock();
    let f = |last_scrape: String, curr_scrape: String, expected: usize| {
        let _workers = Workers::start();
        let stale = Arc::new(AtomicUsize::new(0));
        let dst = Arc::clone(&stale);
        let push: PushDataFn = Arc::new(move |_, wr: &WriteRequest| {
            dst.fetch_add(wr.timeseries().len(), Ordering::SeqCst);
        });
        let sw = ScrapeWorker::new(Arc::default(), "test", reads(Vec::new(), false, Arc::default()), push);
        sw.target.send_stale_series(&last_scrape, &curr_scrape, 0, false);
        assert_eq!(stale.load(Ordering::SeqCst), expected, "unexpected number of stale marks");
    };
    let generate_scrape = |n: usize| (0..n).map(|i| format!("foo_{i} 1\n")).collect::<String>();

    f(String::new(), String::new(), 0);
    f(generate_scrape(10), generate_scrape(10), 0);
    f(generate_scrape(10), String::new(), 10);
    f(String::new(), generate_scrape(10), 0);
    f(generate_scrape(10), generate_scrape(3), 7);
    f(generate_scrape(3), generate_scrape(10), 0);
    f(generate_scrape(20000), generate_scrape(10), 19990);
}

#[test]
fn float_label_value_normalizer() {
    let f = |v: &str, expected: &str| {
        let got = crate::scrapework::float_label_value_normalizer().transform(v);
        assert_eq!(&*got, expected, "{v}");
    };
    f("0", "0.0");
    f("1", "1.0");
    f("-1", "-1.0");
    f("100000", "100000.0");
    f("1000000", "1e+06");
    f("1e6", "1e+06");
    f("1E6", "1e+06");
    f("1.00", "1.0");
    f("0.5", "0.5");
    f("0.00001", "1e-05");
    f("+Inf", "+Inf");
    f("Inf", "+Inf");
    f("-Inf", "-Inf");
    f("NaN", "NaN");
    f("", "");
    f("foo", "foo");
}
