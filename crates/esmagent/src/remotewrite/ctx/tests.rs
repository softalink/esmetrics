//! `remotewrite_test.go`
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use esm_protocol::promrelabel;
use esm_protocol::protoparser::prometheus::must_parse_prom_metrics;
use esm_runtime::clock;
use esm_streamaggr::Options;

use super::super::streamaggr::InputPolicy;
use super::*;

struct Case<'a> {
    stream_aggr_config: &'a str,
    relabel_config: &'a str,
    enable_windows: bool,
    dedup_interval: Duration,
    keep_input: bool,
    drop_input: bool,
    input: &'a str,
}

fn check(case: &Case<'_>, expected_rows_pushed_after_relabel: u64, expected_pushed_sample: usize) {
    let pcs = promrelabel::parse_relabel_configs_data(case.relabel_config.as_bytes()).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let opts = OpenFastQueueOpts { max_inmemory_blocks: 100, ..OpenFastQueueOpts::default() };
    let fq = Arc::new(FastQueue::must_open(&dir.path().join("fast-queue-write-test"), "test", opts));
    let rounding = Rounding { significant_figures: 0, round_digits: 100 };
    let ps = PendingSeries::new(&fq, &Arc::new(AtomicBool::new(true)), rounding);
    let sink = Arc::new(Sink {
        fq,
        pss: vec![ps],
        pss_next_idx: AtomicUsize::new(0),
        labels_global: Vec::new(),
        obfuscate_labels: Vec::new(),
        push_failures: Arc::default(),
        rows_dropped_on_push_failure: Arc::default(),
    });

    let policy = InputPolicy { keep_input: case.keep_input, drop_input: case.drop_input };
    let stream_aggr = if case.stream_aggr_config.is_empty() {
        StreamAggr::default()
    } else {
        let opts = Options { enable_windows: case.enable_windows, ..Options::default() };
        let config = case.stream_aggr_config.as_bytes();
        let sas = esm_streamaggr::load_from_data(config, Arc::new(|_| {}), Some(opts), "global").unwrap();
        StreamAggr::for_test(sas, policy)
    };
    let deduplicator = (!case.dedup_interval.is_zero()).then(|| {
        Deduplicator::new(Arc::new(|_| {}), case.enable_windows, case.dedup_interval, Vec::new(), "dedup-global")
    });
    let rwctx = RemoteWriteCtx {
        idx: 0,
        sink: Arc::clone(&sink),
        stream_aggr,
        deduplicator,
        mdx: None,
        enable_metadata: false,
        rows_pushed_after_relabel: Arc::default(),
        rows_dropped_by_relabel: Arc::default(),
        metadata_dropped_on_push_failure: Arc::default(),
        workers: None,
    };

    let input = must_parse_prom_metrics(case.input, clock::now_millis());
    let input_tss: Vec<_> = input.iter().map(|(labels, samples)| TimeSeries { labels, samples }).collect();
    let pcs = Some(&pcs).filter(|pcs| !pcs.is_empty());
    // The input can't be modified, since it is borrowed immutably.
    assert!(rwctx.try_push_timeseries(&input_tss, pcs, false), "cannot push samples to rwctx");

    assert_eq!(rwctx.rows_pushed_after_relabel.get(), expected_rows_pushed_after_relabel);
    assert_eq!(sink.pss[0].pending().series_count(), expected_pushed_sample);
    rwctx.must_stop();
}

const SUM_SAMPLES_OF_DEV: &str = r#"
- match: '{env="dev"}'
  interval: 1m
  outputs: [sum_samples]
"#;

const DEV_AND_BAR: &str = r#"
metric{env="dev"} 10
metric{env="bar"} 20
metric{env="dev"} 15
metric{env="bar"} 25
"#;

#[test]
fn remote_write_context_try_push_time_series() {
    let default = Case {
        stream_aggr_config: "",
        relabel_config: "",
        enable_windows: false,
        dedup_interval: Duration::ZERO,
        keep_input: false,
        drop_input: false,
        input: DEV_AND_BAR,
    };
    // relabeling
    let relabel_config = "
- action: keep
  source_labels: [env]
  regex: \"dev\"
";
    check(&Case { relabel_config, ..default }, 2, 2);
    // relabeling + aggregation
    let relabel_config = "
- action: keep
  source_labels: [env]
  regex: \".*\"
";
    let aggregation = Case { stream_aggr_config: SUM_SAMPLES_OF_DEV, ..default };
    check(&Case { relabel_config, ..aggregation }, 4, 2);
    // aggregation + keepInput
    check(&Case { keep_input: true, ..aggregation }, 4, 4);
    // aggregation + dropInput
    check(&Case { drop_input: true, ..aggregation }, 4, 0);
    // aggregation + keepInput + dropInput
    let input = r#"
metric{env="dev"} 10
metric{env="bar"} 20
metric{env="bar"} 25
"#;
    check(&Case { keep_input: true, drop_input: true, input, ..aggregation }, 3, 1);
    // aggregation + deduplication
    let input = r#"
metric{env="dev"} 10
metric{env="foo"} 20
metric{env="dev"} 15
metric{env="foo"} 25
"#;
    check(&Case { enable_windows: true, dedup_interval: Duration::from_secs(3600), input, ..default }, 4, 0);
}

#[test]
fn is_metadata_enabled_for_url() {
    let f = |name: &str, disable_metadata: &[bool], enable_mdx: &[bool], global: bool, expected: &[bool]| {
        let (disable_metadata, enable_mdx) = (ArrayBool(disable_metadata.to_vec()), ArrayBool(enable_mdx.to_vec()));
        for (idx, &expected) in expected.iter().enumerate() {
            assert_eq!(is_metadata_enabled(idx, &disable_metadata, &enable_mdx, global), expected, "{name}, idx={idx}");
        }
    };
    f("enable metadata globally", &[], &[], true, &[true, true]);
    f("disable metadata globally", &[], &[], false, &[false, false]);
    f("explicitly disable metadata for all URLs", &[true], &[], true, &[false, false]);
    f("explicitly disable metadata for matching URL", &[false, true], &[], true, &[true, false]);
    // for mdx url
    f("metadata is disabled for mdx URL", &[], &[true], true, &[false, false]);
    f(
        "metadata is disabled for mdx URL and -disableMetadata=false will be ignored",
        &[false, false],
        &[false, true],
        true,
        &[true, false],
    );
}

/// The names of the directories come from Go, since both programs must find the queues of each other.
#[test]
fn queue_dirnames() {
    let f =
        |idx: usize, url: &str, want: &str| assert_eq!(queue_dirname(idx, &Url::parse(url).unwrap()), want, "{url}");
    f(0, "http://127.0.0.1:8428/api/v1/write", "1_A1034CECB2A6FE4E");
    f(1, "http://127.0.0.1:8428/api/v1/write?foo=bar#baz", "2_A1034CECB2A6FE4E");
    f(0, "https://us%20er:p%40ss@Example.com/a%2Fb/c d?x=y", "1_0087377E28F154B6");
    f(0, "http://user@[::1]:80", "1_F72B305340F4BC8B");
}
