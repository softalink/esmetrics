// Generated from Go's tests by a script; the rows are unchanged.
use super::{Case, M, S};

pub fn cases(f: &mut Case) {
    // Empty config
    f(&[], S, "", "", "");
    f(&[r#"foo{bar="baz"} 1"#], S, "", "", "0");
    f(&["foo 1\nbaz 2"], S, "", "", "00");

    // Empty by list - aggregate only by time
    f(
        &[r#"
foo{abc="123"} 4
bar 5 11
bar 34 10
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_count_samples 2
bar:1m_count_series 1
bar:1m_last 5
bar:1m_sum_samples 39
foo:1m_count_samples{abc="123"} 2
foo:1m_count_samples{abc="456",de="fg"} 1
foo:1m_count_series{abc="123"} 1
foo:1m_count_series{abc="456",de="fg"} 1
foo:1m_last{abc="123"} 8.5
foo:1m_last{abc="456",de="fg"} 8
foo:1m_sum_samples{abc="123"} 12.5
foo:1m_sum_samples{abc="456",de="fg"} 8
"#,
        r#"
- interval: 1m
  outputs: [count_samples, sum_samples, count_series, last]
"#,
        "11111",
    );

    // Special case: __name__ in `by` list - this is the same as empty `by` list
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_count_samples 1
bar:1m_count_series 1
bar:1m_sum_samples 5
foo:1m_count_samples 3
foo:1m_count_series 2
foo:1m_sum_samples 20.5
"#,
        r#"
- interval: 1m
  by: [__name__]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // Non-empty `by` list with non-existing labels
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_by_bar_foo_count_samples 1
bar:1m_by_bar_foo_count_series 1
bar:1m_by_bar_foo_sum_samples 5
foo:1m_by_bar_foo_count_samples 3
foo:1m_by_bar_foo_count_series 2
foo:1m_by_bar_foo_sum_samples 20.5
"#,
        r#"
- interval: 1m
  by: [foo, bar]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // Non-empty `by` list with existing label
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_by_abc_count_samples 1
bar:1m_by_abc_count_series 1
bar:1m_by_abc_sum_samples 5
foo:1m_by_abc_count_samples{abc="123"} 2
foo:1m_by_abc_count_samples{abc="456"} 1
foo:1m_by_abc_count_series{abc="123"} 1
foo:1m_by_abc_count_series{abc="456"} 1
foo:1m_by_abc_sum_samples{abc="123"} 12.5
foo:1m_by_abc_sum_samples{abc="456"} 8
"#,
        r#"
- interval: 1m
  by: [abc]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // Non-empty `by` list with duplicate existing label
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_by_abc_count_samples 1
bar:1m_by_abc_count_series 1
bar:1m_by_abc_sum_samples 5
foo:1m_by_abc_count_samples{abc="123"} 2
foo:1m_by_abc_count_samples{abc="456"} 1
foo:1m_by_abc_count_series{abc="123"} 1
foo:1m_by_abc_count_series{abc="456"} 1
foo:1m_by_abc_sum_samples{abc="123"} 12.5
foo:1m_by_abc_sum_samples{abc="456"} 8
"#,
        r#"
- interval: 1m
  by: [abc, abc]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // Non-empty `without` list with non-existing labels
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_without_foo_count_samples 1
bar:1m_without_foo_count_series 1
bar:1m_without_foo_sum_samples 5
foo:1m_without_foo_count_samples{abc="123"} 2
foo:1m_without_foo_count_samples{abc="456",de="fg"} 1
foo:1m_without_foo_count_series{abc="123"} 1
foo:1m_without_foo_count_series{abc="456",de="fg"} 1
foo:1m_without_foo_sum_samples{abc="123"} 12.5
foo:1m_without_foo_sum_samples{abc="456",de="fg"} 8
"#,
        r#"
- interval: 1m
  without: [foo]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // Non-empty `without` list with existing labels
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_without_abc_count_samples 1
bar:1m_without_abc_count_series 1
bar:1m_without_abc_sum_samples 5
foo:1m_without_abc_count_samples 2
foo:1m_without_abc_count_samples{de="fg"} 1
foo:1m_without_abc_count_series 1
foo:1m_without_abc_count_series{de="fg"} 1
foo:1m_without_abc_sum_samples 12.5
foo:1m_without_abc_sum_samples{de="fg"} 8
"#,
        r#"
- interval: 1m
  without: [abc]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // Special case: __name__ in `without` list
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#":1m_count_samples 1
:1m_count_samples{abc="123"} 2
:1m_count_samples{abc="456",de="fg"} 1
:1m_count_series 1
:1m_count_series{abc="123"} 1
:1m_count_series{abc="456",de="fg"} 1
:1m_sum_samples 5
:1m_sum_samples{abc="123"} 12.5
:1m_sum_samples{abc="456",de="fg"} 8
"#,
        r#"
- interval: 1m
  without: [__name__]
  outputs: [count_samples, sum_samples, count_series]
"#,
        "1111",
    );

    // drop some input metrics
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar:1m_without_abc_count_samples 1
bar:1m_without_abc_count_series 1
bar:1m_without_abc_sum_samples 5
"#,
        r#"
- interval: 1m
  without: [abc]
  outputs: [count_samples, sum_samples, count_series]
  input_relabel_configs:
  - if: 'foo'
    action: drop
"#,
        "1111",
    );

    // rename output metrics
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"bar-1m-without-abc-count-samples 1
bar-1m-without-abc-count-series 1
bar-1m-without-abc-sum-samples 5
foo-1m-without-abc-count-samples 2
foo-1m-without-abc-count-series 1
foo-1m-without-abc-sum-samples 12.5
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
"#,
        "1111",
    );

    // match doesn't match anything
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        "",
        r#"
- interval: 1m
  without: [abc]
  outputs: [count_samples, sum_samples, count_series]
  match: '{non_existing_label!=""}'
  name: foobar
"#,
        "0000",
    );

    // match matches foo series with non-empty abc label
    f(
        &[r#"
foo{abc="123"} 4
bar 5
foo{abc="123"} 8.5
foo{abc="456",de="fg"} 8
"#],
        M,
        r#"foo:1m_by_abc_count_samples{abc="123"} 2
foo:1m_by_abc_count_samples{abc="456"} 1
foo:1m_by_abc_count_series{abc="123"} 1
foo:1m_by_abc_count_series{abc="456"} 1
foo:1m_by_abc_sum_samples{abc="123"} 12.5
foo:1m_by_abc_sum_samples{abc="456"} 8
"#,
        r#"
- interval: 1m
  by: [abc]
  outputs: [count_samples, sum_samples, count_series]
  name: abcdef
  match:
  - foo{abc=~".+"}
  - '{non_existing_label!=""}'
"#,
        "1011",
    );

    // total output for non-repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 4.34
"#],
        M,
        r#"bar:1m_total{baz="qwe"} 0
foo:1m_total 0
"#,
        r#"
- interval: 1m
  outputs: [total]
"#,
        "11",
    );

    // total output for non-repeated series, ignore first sample 0s
    f(
        &[r#"
foo 123
bar{baz="qwe"} 4.34
"#],
        M,
        r#"bar:1m_total{baz="qwe"} 4.34
foo:1m_total 123
"#,
        r#"
- interval: 1m
  outputs: [total]
  ignore_first_sample_interval: 0s
"#,
        "11",
    );

    // total_prometheus output for non-repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 4.34
"#],
        M,
        r#"bar:1m_total_prometheus{baz="qwe"} 0
foo:1m_total_prometheus 0
"#,
        r#"
- interval: 1m
  outputs: [total_prometheus]
"#,
        "11",
    );

    // total output for repeated series
    f(
        &[r#"
foo 123
bar{baz="qwe"} 1.31
bar{baz="qwe"} 4.34 1
bar{baz="qwe"} 2
foo{baz="qwe"} -5
bar{baz="qwer"} 343
bar{baz="qwer"} 344
foo{baz="qwe"} 10
"#],
        M,
        r#"bar:1m_total{baz="qwe"} 3.03
bar:1m_total{baz="qwer"} 1
foo:1m_total 0
foo:1m_total{baz="qwe"} 15
"#,
        r#"
- interval: 1m
  outputs: [total]
"#,
        "11111111",
    );

    // total_prometheus output for repeated series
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
        r#"bar:1m_total_prometheus{baz="qwe"} 5.02
bar:1m_total_prometheus{baz="qwer"} 1
foo:1m_total_prometheus 0
foo:1m_total_prometheus{baz="qwe"} 15
"#,
        r#"
- interval: 1m
  outputs: [total_prometheus]
"#,
        "11111111",
    );

    // total output for repeated series with group by __name__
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
        r#"bar:1m_total 6.02
foo:1m_total 15
"#,
        r#"
- interval: 1m
  by: [__name__]
  outputs: [total]
"#,
        "11111111",
    );
}
