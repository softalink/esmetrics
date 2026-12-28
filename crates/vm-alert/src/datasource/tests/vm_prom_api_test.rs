use super::super::client_prom::unmarshal_instant;
use super::metric;
use crate::datasource::Metric;

#[test]
fn prom_instant_unmarshal_positive() {
    let f = |data: &str, want: &[Metric]| assert_eq!(unmarshal_instant(data).unwrap(), want);

    f(
        r#"[{"metric":{"__name__":"up"},"value":[1583780000,"42"]}]"#,
        &[metric(&[("__name__", "up")], 1_583_780_000, 42.0)],
    );
    f(
        r#"[
{"metric":{"__name__":"up"},"value":[1583780000,"42"]},
{"metric":{"__name__":"foo"},"value":[1583780001.123,"7"]},
{"metric":{"__name__":"baz", "instance":"bar"},"value":[1.583780002E9,"8"]}]"#,
        &[
            metric(&[("__name__", "up")], 1_583_780_000, 42.0),
            metric(&[("__name__", "foo")], 1_583_780_001, 7.0),
            metric(&[("__name__", "baz"), ("instance", "bar")], 1_583_780_002, 8.0),
        ],
    );
}

#[test]
fn prom_instant_unmarshal_negative() {
    let f = |data: &str| assert!(unmarshal_instant(data).is_err(), "{data}");
    f("");
    f("foo");
    f(r#"[{"metric":{"__name__":"up"},"value":[1583780000,"42"]},"#);
    f(r#"[{"metric":{"__name__"},"value":[1583780000,"42"]},"#);
    // no `metric` object
    f(r#"[{"value":[1583780000,"42"]}]"#);
    // no `value` object
    f(r#"[{"metric":{"__name__":"up"}}]"#);
    // less than 2 values in `value` object
    f(r#"[{"metric":{"__name__":"up"},"value":["42"]}]"#);
    f(r#"[{"metric":{"__name__":"up"},"value":[1583780000]}]"#);
    // non-numeric sample value
    f(r#"[{"metric":{"__name__":"up"},"value":[1583780000,"foo"]}]"#);
    // non-numeric timestamp
    f(r#"[{"metric":{"__name__":"up"},"value":["foo","42"]}]"#);
}
