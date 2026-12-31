use std::time::Duration;

use super::*;

#[test]
fn duration_set_failure() {
    for value in
        ["foobar", "5foobar", "ah", "134xd", "2.43sdfw", "12345", "999y", "100000000000y", "-1", "-34h", "1mM", "1m"]
    {
        assert!(RetentionDuration::parse(value).is_err(), "expecting non-nil error for {value:?}");
    }
}

#[test]
fn duration_set_success() {
    for (value, msecs, value_string) in [
        ("", 0, ""),
        ("0", 0, "0"),
        ("1", 2678400000, "1"),
        ("123.456", 330664550400, "123.456"),
        ("1h", 3600000, "1h"),
        ("1.5d", 129600000, "1.5d"),
        ("2.3W", 1391040000, "2.3w"),
        ("1w", 604800000, "1w"),
        ("0.25y", 7884000000, "0.25y"),
        ("3M", 8035200000, "3M"),
        ("100y", 3153600000000, "100y"),
    ] {
        let d = RetentionDuration::parse(value).unwrap();
        assert_eq!(d.milliseconds(), msecs, "{value:?}");
        assert_eq!(d.to_flag_string(), value_string);
    }
}

#[test]
fn duration_duration() {
    for (value, want) in [
        ("0", Duration::from_millis(0)),
        ("1", Duration::from_millis(2678400000)),
        ("1h", Duration::from_millis(3600000)),
        ("1.5d", Duration::from_millis(129600000)),
        ("1w", Duration::from_millis(604800000)),
        ("0.25y", Duration::from_millis(7884000000)),
    ] {
        assert_eq!(RetentionDuration::parse(value).unwrap().duration(), want, "{value:?}");
    }
}

#[test]
fn extended_duration_set_failure() {
    for value in ["foobar", "5foobar", "ah", "134xd", "2.43sdfw", "1", "5", "123.456", "-1h", "-34d", "1x", "abc5d"] {
        assert!(ExtendedDuration::parse(value).is_err(), "expecting non-nil error for {value:?}");
    }
}

#[test]
fn extended_duration_set_success() {
    for (value, msecs) in [
        ("", 0),
        ("0", 0),
        ("1s", 1000),
        ("30s", 30000),
        ("1h", 3600000),
        ("2h", 7200000),
        ("1.5h", 5400000),
        ("1d", 86400000),
        ("1.5d", 129600000),
        ("7d", 604800000),
        ("1w", 604800000),
        ("2w", 1209600000),
        ("1y", 31536000000),
        ("0.25y", 7884000000),
        ("1D", 86400000),
        ("1W", 604800000),
        ("1Y", 31536000000),
        ("1m", 60000),
        ("30m", 1800000),
    ] {
        let d = ExtendedDuration::parse(value).unwrap();
        assert_eq!(d.milliseconds(), msecs, "{value:?}");
        assert_eq!(d.to_flag_string(), value.to_lowercase());
    }
}

#[test]
fn extended_duration_duration() {
    for (value, want) in [
        ("0", Duration::from_millis(0)),
        ("1s", Duration::from_millis(1000)),
        ("1m", Duration::from_millis(60000)),
        ("1h", Duration::from_millis(3600000)),
        ("1d", Duration::from_millis(86400000)),
        ("1w", Duration::from_millis(604800000)),
        ("1y", Duration::from_millis(31536000000)),
        ("1.5d", Duration::from_millis(129600000)),
    ] {
        assert_eq!(ExtendedDuration::parse(value).unwrap().duration(), want, "{value:?}");
    }
}

#[test]
fn extended_duration_json() {
    for value in ["0", "1h", "1d", "1w", "1y"] {
        let d = ExtendedDuration::parse(value).unwrap();
        let mut d2 = ExtendedDuration::default();
        d2.unmarshal_json(&d.marshal_json()).unwrap();
        assert_eq!(d.milliseconds(), d2.milliseconds());
        assert_eq!(d.to_flag_string(), d2.to_flag_string());
    }
}
