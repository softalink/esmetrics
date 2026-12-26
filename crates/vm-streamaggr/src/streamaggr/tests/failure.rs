// Generated from Go's tests by a script; the rows are unchanged.

pub fn cases(f: &mut dyn FnMut(&str)) {
    // Invalid config
    f(r#"foobar"#);

    // Unknown option
    f(r#"
- interval: 1m
  outputs: [total]
  foobar: baz
"#);

    // null config
    f(r#"
- null
"#);
    f(r#"
- interval: 1m
  outputs: [total]
- null
"#);

    // missing interval
    f(r#"
- outputs: [total]
"#);

    // missing outputs
    f(r#"
- interval: 1m
"#);

    // Bad interval
    f(r#"
- interval: 1foo
  outputs: [total]
"#);

    // Invalid output
    f(r#"
- interval: 1m
  outputs: [foobar]
"#);

    // Negative interval
    f(r#"
- outputs: [total]
  interval: -5m
"#);
    // Too small interval
    f(r#"
- outputs: [total]
  interval: 10ms
"#);

    // bad dedup_interval
    f(r#"
- interval: 1m
  dedup_interval: 1foo
  outputs: ["quantiles"]
"#);

    // interval isn't multiple of dedup_interval
    f(r#"
- interval: 1m
  dedup_interval: 35s
  outputs: ["quantiles"]
"#);

    // dedup_interval is bigger than dedup_interval
    f(r#"
- interval: 1m
  dedup_interval: 1h
  outputs: ["quantiles"]
"#);

    // bad staleness_interval
    f(r#"
- interval: 1m
  staleness_interval: 1foo
  outputs: ["quantiles"]
"#);

    // staleness_interval should be > interval
    f(r#"
- interval: 1m
  staleness_interval: 30s
  outputs: ["quantiles"]
"#);

    // staleness_interval should be multiple of interval
    f(r#"
- interval: 1m
  staleness_interval: 100s
  outputs: ["quantiles"]
"#);

    // keep_metric_names is set for multiple inputs
    f(r#"
- interval: 1m
  keep_metric_names: true
  outputs: ["total", "increase"]
"#);

    // keep_metric_names is set for unsupported input
    f(r#"
- interval: 1m
  keep_metric_names: true
  outputs: ["histogram_bucket"]
"#);

    // Invalid input_relabel_configs
    f(r#"
- interval: 1m
  outputs: [total]
  input_relabel_configs:
  - foo: bar
"#);
    f(r#"
- interval: 1m
  outputs: [total]
  input_relabel_configs:
  - action: replace
"#);

    // Invalid output_relabel_configs
    f(r#"
- interval: 1m
  outputs: [total]
  output_relabel_configs:
  - foo: bar
"#);
    f(r#"
- interval: 1m
  outputs: [total]
  output_relabel_configs:
  - action: replace
"#);

    // Both by and without are non-empty
    f(r#"
- interval: 1m
  outputs: [total]
  by: [foo]
  without: [bar]
"#);

    // Invalid quantiles()
    f(r#"
- interval: 1m
  outputs: ["quantiles("]
"#);
    f(r#"
- interval: 1m
  outputs: ["quantiles()"]
"#);
    f(r#"
- interval: 1m
  outputs: ["quantiles(foo)"]
"#);
    f(r#"
- interval: 1m
  outputs: ["quantiles(-0.5)"]
"#);
    f(r#"
- interval: 1m
  outputs: ["quantiles(1.5)"]
"#);
    f(r#"
- interval: 1m
  outputs: [total, total]
"#);
    // "quantiles(0.5)", "quantiles(0.9)" should be set as "quantiles(0.5, 0.9)"
    f(r#"
- interval: 1m
  outputs: ["quantiles(0.5)", "quantiles(0.9)"]
"#);
}
