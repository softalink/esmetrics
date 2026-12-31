//! Values parsed and printed exactly as Go does. The expectations come from Go 1.26.
use std::time::Duration;

use esm_runtime::flagutil::FlagValue;
use esm_runtime::gofmt::format_e3;

#[test]
fn integers_take_go_prefixes_and_underscores() {
    for (s, want) in [
        ("10", 10),
        ("0x10", 16),
        ("0X_1f", 31),
        ("1_000", 1000),
        ("0o17", 15),
        ("017", 15),
        ("0_17", 15),
        ("0b101", 5),
        ("-0x10", -16),
        ("+7", 7),
        ("00", 0),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(i64::parse(s), Ok(want), "{s}");
    }
    for s in ["08", "_1", "1_", "1__0", "0x", "0x_", "-_1", "", "-", "1.5"] {
        assert_eq!(i64::parse(s), Err("parse error".to_owned()), "{s}");
        assert_eq!(u64::parse(s), Err("parse error".to_owned()), "{s}");
    }
    assert_eq!(i64::parse("9223372036854775808"), Err("value out of range".to_owned()));
    assert_eq!(u64::parse("9223372036854775808"), Ok(1 << 63));
    assert_eq!(usize::parse("0x1_0"), Ok(16));
    for s in ["-1", "+7"] {
        assert!(u64::parse(s).is_err(), "{s}");
    }
}

#[test]
fn fractional_durations_match_go() {
    for (s, nanos) in [
        ("0.29m", 17_400_000_000),
        ("0.57h", 2_052_000_000_000),
        ("1.000000001h", 3_600_000_003_600),
        ("0.3333333333333333333333h", 1_200_000_000_000),
        ("0.100000000000000000000h", 360_000_000_000),
        ("1.0000000000000000000000001s", 1_000_000_000),
        ("2.675s", 2_675_000_000),
        ("0.000000000001h", 3),
        ("9223372036854775807ns", 9_223_372_036_854_775_807),
        (".5s", 500_000_000),
        ("5.s", 5_000_000_000),
        ("4.35us", 4350),
    ] {
        assert_eq!(Duration::parse(s), Ok(Duration::from_nanos(nanos)), "{s}");
    }
    for s in ["9223372036854775808ns", "2562047.9h", ".s", "1"] {
        assert!(Duration::parse(s).is_err(), "{s}");
    }
}

#[test]
fn exponent_format_of_non_finite_values() {
    assert_eq!(format_e3(f64::INFINITY), "+Inf");
    assert_eq!(format_e3(f64::NEG_INFINITY), "-Inf");
    assert_eq!(format_e3(f64::NAN), "NaN");
}
