// Generated from Go's tests by a script; the rows are unchanged.
use super::{Case, M, S};

pub fn cases(f: &mut Case) {
    // no stale quantiles should be produced
    f(
        &[
            r#"
cpu_usage{cpu="1"} 3
cpu_usage{cpu="2"} 3"#,
            r#"cpu_usage{cpu="2"} 4"#,
        ],
        M,
        r#"cpu_usage:1m_quantiles{cpu="1",quantile="1"} 3
cpu_usage:1m_quantiles{cpu="2",quantile="1"} 3
cpu_usage:1m_quantiles{cpu="2",quantile="1"} 4
"#,
        r#"
- interval: 1m
  outputs: ["quantiles(1)"]
"#,
        "111",
    );

    // append additional label
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5 10
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar-1m-without-abc-count-samples{new_label="must_keep_metric_name"} 1
bar-1m-without-abc-count-series{new_label="must_keep_metric_name"} 1
bar-1m-without-abc-sum-samples{new_label="must_keep_metric_name"} 5
foo-1m-without-abc-count-samples{new_label="must_keep_metric_name"} 2
foo-1m-without-abc-count-series{new_label="must_keep_metric_name"} 1
foo-1m-without-abc-sum-samples{new_label="must_keep_metric_name"} 12.5
"#,
        r#"
- interval: 1m
  without: [abc]
  outputs: [count_samples, sum_samples, count_series]
  output_relabel_configs:
  - action: replace_all
    source_labels: [__name__]
    regex: ":|_"
    replacement: "-"
    target_label: __name__
  - action: drop
    source_labels: [de]
    regex: fg
  - target_label: new_label
    replacement: must_keep_metric_name
"#,
        "1111",
    );

    // test rate_sum and rate_avg
    f(
        &[
            r#"
foo{abc="123", cde="1"} 3
foo{abc="456", cde="1"} 8.5
foo 12 34
"#,
            r#"
foo{abc="123", cde="1"} 8
foo{abc="456", cde="1"} 11
"#,
        ],
        M,
        r#"foo:1m_by_cde_rate_avg{cde="1"} 0.0625
foo:1m_by_cde_rate_sum{cde="1"} 0.125
"#,
        r#"
- interval: 1m
  by: [cde]
  outputs: [rate_sum, rate_avg]
"#,
        "11111",
    );

    // test rate_sum with out of order samples
    f(
        &[
            r#"
foo 1
"#,
            r#"
foo 61
"#,
            r#"
foo 31 -70
foo 91
"#,
            r#"
foo 121
"#,
        ],
        M,
        r#"foo:1m_rate_sum 1
foo:1m_rate_sum 0.5
foo:1m_rate_sum 0.5
"#,
        r#"
- interval: 1m
  outputs: [rate_sum]
"#,
        "11111",
    );

    // test rate_sum and rate_avg with different staleness intervals
    f(
        &[
            r#"
foo{abc="123", cde="1"} 1
foo{abc="123", cde="1"} 2 1
foo{abc="456", cde="1"} 3
foo{abc="456", cde="1"} 4 1
foo{abc="777", cde="1"} 5
foo{abc="777", cde="1"} 6 1
"#,
            "",
            r#"
foo{abc="123", cde="1"} 121
foo{abc="123", cde="1"} 122 1
foo{abc="456", cde="1"} 123
foo{abc="456", cde="1"} 124 1
foo{abc="777", cde="1"} 125
foo{abc="777", cde="1"} 126 1
"#,
        ],
        M,
        r#"foo:1m_by_cde_rate_avg{cde="1"} 1
foo:1m_by_cde_rate_avg{cde="1"} 1
foo:1m_by_cde_rate_sum{cde="1"} 3
foo:1m_by_cde_rate_sum{cde="1"} 3
foo:1m_without_abc_rate_avg{cde="1"} 1
foo:1m_without_abc_rate_avg{cde="1"} 1
foo:1m_without_abc_rate_sum{cde="1"} 3
foo:1m_without_abc_rate_sum{cde="1"} 3
"#,
        r#"            
- interval: 1m
  by: [cde]
  outputs: [rate_sum, rate_avg]
  enable_windows: true
- interval: 1m
  staleness_interval: 2m
  without: [abc]
  outputs: [rate_sum, rate_avg]
  enable_windows: true
"#,
        "111111111111",
    );

    // rate_sum and rate_avg with duplicated events
    f(
        &[r#"
foo{abc="123", cde="1"} 4  10
foo{abc="123", cde="1"} 4  10
"#],
        M,
        "",
        r#"
- interval: 1m
  outputs: [rate_sum, rate_avg]
"#,
        "11",
    );

    // rate_sum and rate_avg for a single sample
    f(
        &[r#"
foo 4  10
bar 5  10
"#],
        M,
        "",
        r#"
- interval: 1m
  outputs: [rate_sum, rate_avg]
"#,
        "11",
    );

    // unique_samples output
    f(
        &[r#"
foo 1  10
foo 2  20
foo 1  10
foo 2  20
foo 3  20
"#],
        M,
        r#"foo:1m_unique_samples 3
"#,
        r#"
- interval: 1m
  outputs: [unique_samples]
"#,
        "11111",
    );

    // keep_metric_names
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
bar -34.3
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar 2
foo{abc="123"} 2
foo{abc="456",de="fg"} 1
"#,
        r#"
- interval: 1m
  keep_metric_names: true
  outputs: [count_samples]
"#,
        "11111",
    );

    // drop_input_labels
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
bar -34.3
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar 2
foo 2
foo{de="fg"} 1
"#,
        r#"
- interval: 1m
  drop_input_labels: [abc]
  keep_metric_names: true
  outputs: [count_samples]
"#,
        "11111",
    );

    f(
        &[
            r#"
foo 123
bar 567
"#,
            "",
            "",
        ],
        30 * S,
        r#"bar:1m_sum_samples 567
foo:1m_sum_samples 123
"#,
        r#"
- interval: 1m
  outputs: [sum_samples]
  dedup_interval: 30s
"#,
        "11",
    );

    f(
        &[
            r#"
foo 123
bar{baz="qwe"} 1.32
bar{baz="qwe"} 4.34
bar{baz="qwe"} 2
foo{baz="qwe"} -5
bar{baz="qwer"} 343
bar{baz="qwer"} 344
foo{baz="qwe"} 10
"#,
            "",
            "",
        ],
        30 * S,
        r#"bar:1m_sum_samples{baz="qwe"} 4.34
bar:1m_sum_samples{baz="qwer"} 344
foo:1m_sum_samples 123
foo:1m_sum_samples{baz="qwe"} 10
"#,
        r#"
- interval: 1m
  dedup_interval: 30s
  outputs: [sum_samples]
"#,
        "11111111",
    );

    // Reproduce issue #11261: sum_samples_total must be monotonic with enable_windows: true
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11262
    f(
        &[
            r#"
test_delta 1
"#,
            r#"
test_delta 1
"#,
            r#"
test_delta 1
"#,
            r#"
test_delta 1
"#,
        ],
        M,
        r#"test_delta 1
test_delta 2
test_delta 3
test_delta 4
"#,
        r#"
- interval: 1m
  keep_metric_names: true
  outputs: [sum_samples_total]
  enable_windows: true
"#,
        "1111",
    );

    // Reproduce issue #11707: samples from both windows in one push must not move the increase into the next window
    f(
        &[
            r#"
foo 0
"#,
            r#"
foo 0 -25
"#,
            r#"
foo 1 -2
foo 1 1
"#,
            r#"
foo 1 -25
"#,
            r#"
foo 2 -2
foo 2 1
"#,
            r#"
foo 2 -25
"#,
            r#"
foo 3 -2
foo 3 1
"#,
        ],
        30 * S,
        r#"foo:1m_increase 1
foo:1m_increase 1
foo:1m_increase 1
foo:1m_total 1
foo:1m_total 2
foo:1m_total 3
"#,
        r#"
- interval: 1m
  outputs: [increase, total]
  enable_windows: true
"#,
        "1111111111",
    );

    // https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11810
    // rate_sum with enable_windows must skip out-of-order samples across windows instead of treating them as counter resets.
    f(
        &[
            r#"
foo 1000000
foo 1000005 5
"#,
            r#"
foo 1000065 35
bar 1 -30
"#,
            r#"
foo 1000045 -10
"#,
            r#"
foo 1000090
"#,
            "",
            "",
        ],
        30 * S,
        r#"foo:1m_rate_sum 1
foo:1m_rate_sum 1
"#,
        r#"
- interval: 1m
  outputs: [rate_sum]
  enable_windows: true
"#,
        "111111",
    );
}
