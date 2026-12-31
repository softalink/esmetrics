use esm_encoding::decimal::STALE_NAN;
use esm_gotemplate::time::Time;

use super::file;
use super::input::{SequenceValue, Series, parse_input_series, parse_input_value};
use super::*;

const OMITTED: SequenceValue = SequenceValue { value: 0.0, is_omitted: true };

fn value(value: f64) -> SequenceValue {
    SequenceValue { value, is_omitted: false }
}

#[test]
fn parse_input_value_failure() {
    let f = |input: &str| assert!(parse_input_value(input, true).is_err(), "{input:?}");

    f("");
    f("x4");
    f("testfailed");
    f("stalex3");
    f("1+stalex3");
}

#[test]
#[allow(clippy::approx_constant)]
fn parse_input_value_success() {
    let f = |input: &str, want: &[SequenceValue]| {
        let got = parse_input_value(input, true).unwrap();
        assert_eq!(got.len(), want.len(), "{input:?}");
        for (got, want) in got.iter().zip(want) {
            assert_eq!(got.is_omitted, want.is_omitted, "{input:?}");
            let is_equal = got.value == want.value || (got.value.is_nan() && want.value.is_nan());
            assert!(is_equal, "{input:?}: got {got:?}; want {want:?}");
            // Go accepts any NaN for a stale one.
            assert_eq!(got.value.to_bits() == STALE_NAN.to_bits(), want.value.to_bits() == STALE_NAN.to_bits());
        }
    };

    f("-4", &[value(-4.0)]);
    f("_", &[OMITTED]);
    f("stale", &[value(STALE_NAN)]);
    f(" stale    2", &[value(STALE_NAN), value(2.0)]);
    f("-4x1", &[value(-4.0), value(-4.0)]);
    f("_x1", &[OMITTED]);
    f(
        "1+1x2 0.1 0.1+0.3x2 3.14",
        &[value(1.0), value(2.0), value(3.0), value(0.1), value(0.1), value(0.4), value(0.7), value(3.14)],
    );
    f("2-1x4", &[value(2.0), value(1.0), value(0.0), value(-1.0), value(-2.0)]);
    f(
        "1+1x1 _ -4 stale 3+20x1",
        &[value(1.0), value(2.0), OMITTED, value(-4.0), value(STALE_NAN), value(3.0), value(23.0)],
    );
    f("Inf +Inf -Inf", &[value(f64::INFINITY), value(f64::INFINITY), value(f64::NEG_INFINITY)]);
    f("Nan Infx2", &[value(f64::NAN), value(f64::INFINITY), value(f64::INFINITY), value(f64::INFINITY)]);
    f("NaNx2", &[value(f64::NAN), value(f64::NAN), value(f64::NAN)]);
    f(
        "4e9+1x2 -3e-2x2 1e-2-1x1",
        &[
            value(4_000_000_000.0),
            value(4_000_000_001.0),
            value(4_000_000_002.0),
            value(-0.03),
            value(-0.03),
            value(-0.03),
            value(0.01),
            value(-0.99),
        ],
    );
}

fn parse_series(series: &str, values: &str) -> Result<()> {
    let input = [Series { series: series.to_owned(), values: values.to_owned() }];
    parse_input_series(&input, Duration::default(), Time::now()).map(drop)
}

#[test]
fn parse_input_series_success() {
    let f = |series: &str, values: &str| parse_series(series, values).unwrap();

    f(r#"test"#, "1");
    f(r#"test{}"#, "1");
    f(r#"test{env="prod",job="a" }"#, "1");
    f(r#"{__name__="test",env="prod",job="a" }"#, "1");
}

#[test]
fn parse_input_series_fail() {
    let f = |series: &str, values: &str| assert!(parse_series(series, values).is_err(), "{series:?}");

    f(r#""#, "1");
    f(r#"{}"#, "1");
    f(r#"{env="prod",job="a" or env="dev",job="b"}"#, "1");
}

#[test]
fn parse_start_timestamp() {
    let f = |s: &str, want: Time| assert_eq!(file::parse_start_timestamp(s).unwrap(), want, "{s:?}");

    f("1700000000", Time::unix(1_700_000_000, 0));
    f("1700000000.5", Time::unix(1_700_000_000, 500_000_000));
    f("2024-06-01T12:00:00Z", Time::utc_date(2024, 6, 1, 12, 0, 0, 0));
    f("2024-06-01T14:00:00+02:00", Time::utc_date(2024, 6, 1, 12, 0, 0, 0));
}

#[test]
fn parse_start_timestamp_failure() {
    let f = |s: &str| assert!(file::parse_start_timestamp(s).is_err(), "{s:?}");

    f("");
    f("yesterday");
    f("2024-06-01");
    f("2024-06-01 12:00:00");
    f("NaN");
    f("Inf");
    f("-Inf");
    f("1e30");
}

#[cfg(windows)]
#[test]
fn rule_files_next_to_the_test_file() {
    for (test_file, rule_file, want) in [
        ("C:/dir/test.yml", "rules.yml", "C:/dir/rules.yml"),
        ("C:/dir/test.yml", "../rules.yml", "C:/rules.yml"),
        ("C:/test.yml", "rules.yml", "C:/rules.yml"),
        ("//server/share/test.yml", "rules.yml", "//server/share/rules.yml"),
        ("test.yml", "rules.yml", "rules.yml"),
        ("C:/dir/test.yml", r"D:\rules.yml", r"D:\rules.yml"),
    ] {
        assert_eq!(super::resolve_rule_file(test_file, rule_file), want, "{test_file} {rule_file}");
    }
}
