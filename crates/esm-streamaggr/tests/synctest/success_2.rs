// Generated from Go's tests by a script; the rows are unchanged.
use super::{Case, M};

pub fn cases(f: &mut Case) {
    // total_prometheus output for repeated series with group by __name__
    f(
        &[r#"
foo 123
bar{baz="qwe"} 1.32
bar{baz="qwe"} 4.34 1
bar{baz="qwe"} 2 2
foo{baz="qwe"} -5
bar{baz="qwer"} 343
bar{baz="qwer"} 344
foo{baz="qwe"} 10
"#],
        M,
        r#"bar:1m_total_prometheus 6.02
foo:1m_total_prometheus 15
"#,
        r#"
- interval: 1m
  by: [__name__]
  outputs: [total_prometheus]
"#,
        "11111111",
    );

    // total output must skip a duplicate sample with the same timestamp and a lower value instead of treating it as a counter reset
    f(
        &[r#"
foo 100
foo 105 10
foo 103 10
foo 105 10
foo 110 20
"#],
        M,
        r#"foo:1m_total 10
"#,
        r#"
- interval: 1m
  outputs: [total]
"#,
        "11111",
    );

    // increase output for non-repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 4.34
"#],
        M,
        r#"bar:1m_increase{baz="qwe"} 0
foo:1m_increase 0
"#,
        r#"
- interval: 1m
  outputs: [increase]
"#,
        "11",
    );

    // increase_prometheus output for non-repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 4.34
"#],
        M,
        r#"bar:1m_increase_prometheus{baz="qwe"} 0
foo:1m_increase_prometheus 0
"#,
        r#"
- interval: 1m
  outputs: [increase_prometheus]
"#,
        "11",
    );

    // increase output for repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 1.32
bar{baz="qwe"} 4.34 1
bar{baz="qwe"} 2 2
foo{baz="qwe"} -5
bar{baz="qwer"} 343
bar{baz="qwer"} 344
foo{baz="qwe"} 10
"#],
        M,
        r#"bar:1m_increase{baz="qwe"} 5.02
bar:1m_increase{baz="qwer"} 1
foo:1m_increase 0
foo:1m_increase{baz="qwe"} 15
"#,
        r#"
- interval: 1m
  outputs: [increase]
"#,
        "11111111",
    );

    // increase_prometheus output for repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 1.32
bar{baz="qwe"} 4.34 1
bar{baz="qwe"} 2 2
foo{baz="qwe"} -5
bar{baz="qwer"} 343
bar{baz="qwer"} 344
foo{baz="qwe"} 10
"#],
        M,
        r#"bar:1m_increase_prometheus{baz="qwe"} 5.02
bar:1m_increase_prometheus{baz="qwer"} 1
foo:1m_increase_prometheus 0
foo:1m_increase_prometheus{baz="qwe"} 15
"#,
        r#"
- interval: 1m
  outputs: [increase_prometheus]
"#,
        "11111111",
    );

    // increase, increase_prometheus, total, total_prometheus outputs with different staleness intervals
    f(
        &[
            r#"
foo 5
bar 200
"#,
            r#"
foo 10
bar 201
"#,
            "",
            r#"
foo 7
bar 205
"#,
        ],
        M,
        r#"bar:1m_increase 200
bar:1m_increase 1
bar:1m_increase 205
bar:1m_increase_prometheus 0
bar:1m_increase_prometheus 1
bar:1m_increase_prometheus 0
bar:1m_total 200
bar:1m_total 201
bar:1m_total 205
bar:1m_total_prometheus 0
bar:1m_total_prometheus 1
bar:1m_total_prometheus 0
bar:1m_without_non_existing_label_increase 0
bar:1m_without_non_existing_label_increase 1
bar:1m_without_non_existing_label_increase 4
bar:1m_without_non_existing_label_increase_prometheus 0
bar:1m_without_non_existing_label_increase_prometheus 1
bar:1m_without_non_existing_label_increase_prometheus 4
bar:1m_without_non_existing_label_total 0
bar:1m_without_non_existing_label_total 1
bar:1m_without_non_existing_label_total 1
bar:1m_without_non_existing_label_total 5
bar:1m_without_non_existing_label_total_prometheus 0
bar:1m_without_non_existing_label_total_prometheus 1
bar:1m_without_non_existing_label_total_prometheus 1
bar:1m_without_non_existing_label_total_prometheus 5
foo:1m_increase 5
foo:1m_increase 5
foo:1m_increase 7
foo:1m_increase_prometheus 0
foo:1m_increase_prometheus 5
foo:1m_increase_prometheus 0
foo:1m_total 5
foo:1m_total 10
foo:1m_total 7
foo:1m_total_prometheus 0
foo:1m_total_prometheus 5
foo:1m_total_prometheus 0
foo:1m_without_non_existing_label_increase 0
foo:1m_without_non_existing_label_increase 5
foo:1m_without_non_existing_label_increase 7
foo:1m_without_non_existing_label_increase_prometheus 0
foo:1m_without_non_existing_label_increase_prometheus 5
foo:1m_without_non_existing_label_increase_prometheus 7
foo:1m_without_non_existing_label_total 0
foo:1m_without_non_existing_label_total 5
foo:1m_without_non_existing_label_total 5
foo:1m_without_non_existing_label_total 12
foo:1m_without_non_existing_label_total_prometheus 0
foo:1m_without_non_existing_label_total_prometheus 5
foo:1m_without_non_existing_label_total_prometheus 5
foo:1m_without_non_existing_label_total_prometheus 12
"#,
        r#"
- interval: 1m
  ignore_first_sample_interval: 0s
  outputs: [increase, increase_prometheus, total, total_prometheus]
- interval: 1m
  staleness_interval: 2m
  without: [non_existing_label]
  outputs: [increase, increase_prometheus, total, total_prometheus]
"#,
        "111111",
    );

    // sum_sample and sum_samples_total outputs with different staleness intervals
    f(
        &[
            r#"
foo 1
foo 2 1
foo{bar="baz"} 2
"#,
            r#"
foo 4
"#,
            "",
            "",
            r#"
foo 6
"#,
            "",
            "",
        ],
        M,
        r#"foo:1m_sum_samples 3
foo:1m_sum_samples 4
foo:1m_sum_samples 6
foo:1m_sum_samples_total 3
foo:1m_sum_samples_total 7
foo:1m_sum_samples_total 6
foo:1m_sum_samples_total{bar="baz"} 2
foo:1m_sum_samples{bar="baz"} 2
foo:1m_without_non-existing-label_sum_samples 3
foo:1m_without_non-existing-label_sum_samples 4
foo:1m_without_non-existing-label_sum_samples 0
foo:1m_without_non-existing-label_sum_samples 6
foo:1m_without_non-existing-label_sum_samples 0
foo:1m_without_non-existing-label_sum_samples_total 3
foo:1m_without_non-existing-label_sum_samples_total 7
foo:1m_without_non-existing-label_sum_samples_total 7
foo:1m_without_non-existing-label_sum_samples_total 6
foo:1m_without_non-existing-label_sum_samples_total 6
foo:1m_without_non-existing-label_sum_samples_total{bar="baz"} 2
foo:1m_without_non-existing-label_sum_samples_total{bar="baz"} 2
foo:1m_without_non-existing-label_sum_samples{bar="baz"} 2
foo:1m_without_non-existing-label_sum_samples{bar="baz"} 0
foo:5m_by_bar_sum_samples 13
foo:5m_by_bar_sum_samples_total 13
foo:5m_by_bar_sum_samples_total{bar="baz"} 2
foo:5m_by_bar_sum_samples{bar="baz"} 2
"#,
        r#"
- interval: 1m
  staleness_interval: 1m
  outputs: [ sum_samples, sum_samples_total]
- interval: 1m
  staleness_interval: 2m
  without: [non-existing-label]
  outputs: [ sum_samples, sum_samples_total]
- interval: 5m
  by: [bar]
  outputs: [sum_samples, sum_samples_total]
"#,
        "11111",
    );

    // min and max outputs
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_max 5
bar:1m_min 5
foo:1m_max{abc="123"} 8.5
foo:1m_max{abc="456",de="fg"} 8
foo:1m_min{abc="123"} 4
foo:1m_min{abc="456",de="fg"} 8
"#,
        r#"
- interval: 1m
  outputs: [min, max]
"#,
        "1111",
    );

    // avg output
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_avg 5
foo:1m_avg{abc="123"} 6.25
foo:1m_avg{abc="456",de="fg"} 8
"#,
        r#"
- interval: 1m
  outputs: [avg]
"#,
        "1111",
    );

    // stddev output
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_stddev 0
foo:1m_stddev{abc="123"} 2.25
foo:1m_stddev{abc="456",de="fg"} 0
"#,
        r#"
- interval: 1m
  outputs: [stddev]
"#,
        "1111",
    );

    // stdvar output
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_stdvar 0
foo:1m_stdvar{abc="123"} 5.0625
foo:1m_stdvar{abc="456",de="fg"} 0
"#,
        r#"
- interval: 1m
  outputs: [stdvar]
"#,
        "1111",
    );

    // histogram_bucket output
    f(
        &[r#"
cpu_usage{cpu="1"} 12.5
cpu_usage{cpu="1"} 13.3
cpu_usage{cpu="1"} 13
cpu_usage{cpu="1"} 12
cpu_usage{cpu="1"} 14
cpu_usage{cpu="1"} 25
cpu_usage{cpu="2"} 90
"#],
        M,
        r#"cpu_usage:1m_histogram_bucket{cpu="1",vmrange="1.136e+01...1.292e+01"} 2
cpu_usage:1m_histogram_bucket{cpu="1",vmrange="1.292e+01...1.468e+01"} 3
cpu_usage:1m_histogram_bucket{cpu="1",vmrange="2.448e+01...2.783e+01"} 1
cpu_usage:1m_histogram_bucket{cpu="2",vmrange="8.799e+01...1.000e+02"} 1
"#,
        r#"
- interval: 1m
  outputs: [histogram_bucket]
"#,
        "1111111",
    );

    // histogram_bucket output without cpu
    f(
        &[r#"
cpu_usage{cpu="1"} 12.5
cpu_usage{cpu="1"} 13.3
cpu_usage{cpu="1"} 13
cpu_usage{cpu="1"} 12
cpu_usage{cpu="1"} 14
cpu_usage{cpu="1"} 25
cpu_usage{cpu="2"} 90
"#],
        M,
        r#"cpu_usage:1m_without_cpu_histogram_bucket{vmrange="1.136e+01...1.292e+01"} 2
cpu_usage:1m_without_cpu_histogram_bucket{vmrange="1.292e+01...1.468e+01"} 3
cpu_usage:1m_without_cpu_histogram_bucket{vmrange="2.448e+01...2.783e+01"} 1
cpu_usage:1m_without_cpu_histogram_bucket{vmrange="8.799e+01...1.000e+02"} 1
"#,
        r#"
- interval: 1m
  without: [cpu]
  outputs: [histogram_bucket]
"#,
        "1111111",
    );

    // quantiles output
    f(
        &[r#"
cpu_usage{cpu="1"} 12.5
cpu_usage{cpu="1"} 13.3
cpu_usage{cpu="1"} 13
cpu_usage{cpu="1"} 12
cpu_usage{cpu="1"} 14
cpu_usage{cpu="1"} 25
cpu_usage{cpu="2"} 90
"#],
        M,
        r#"cpu_usage:1m_quantiles{cpu="1",quantile="0"} 12
cpu_usage:1m_quantiles{cpu="1",quantile="0.5"} 13.3
cpu_usage:1m_quantiles{cpu="1",quantile="1"} 25
cpu_usage:1m_quantiles{cpu="2",quantile="0"} 90
cpu_usage:1m_quantiles{cpu="2",quantile="0.5"} 90
cpu_usage:1m_quantiles{cpu="2",quantile="1"} 90
"#,
        r#"
- interval: 1m
  outputs: ["quantiles(0, 0.5, 1)"]
"#,
        "1111111",
    );

    // quantiles output without cpu
    f(
        &[r#"
cpu_usage{cpu="1"} 12.5
cpu_usage{cpu="1"} 13.3
cpu_usage{cpu="1"} 13
cpu_usage{cpu="1"} 12
cpu_usage{cpu="1"} 14
cpu_usage{cpu="1"} 25
cpu_usage{cpu="2"} 90
"#],
        M,
        r#"cpu_usage:1m_without_cpu_quantiles{quantile="0"} 12
cpu_usage:1m_without_cpu_quantiles{quantile="0.5"} 13.3
cpu_usage:1m_without_cpu_quantiles{quantile="1"} 90
"#,
        r#"
- interval: 1m
  without: [cpu]
  outputs: ["quantiles(0, 0.5, 1)"]
"#,
        "1111111",
    );
}
