use super::*;

#[test]
fn formats_like_go() {
    let t = Time::utc_date(2022, 8, 9, 20, 4, 5, 651_387_000);
    for (layout, want) in [
        (RFC3339, "2022-08-09T20:04:05Z"),
        (RFC3339_NANO, "2022-08-09T20:04:05.651387Z"),
        ("Mon Jan _2 15:04:05 2006", "Tue Aug  9 20:04:05 2022"),
        ("Monday, 02-Jan-06 15:04:05 MST", "Tuesday, 09-Aug-22 20:04:05 UTC"),
        ("3:4:5PM 03pm 1/2 __2 002", "8:4:5PM 08pm 8/9 221 221"),
        ("-0700 -07:00 -07 Z0700 -070000 Z07:00:00", "+0000 +00:00 +00 Z +000000 Z"),
        (".000 .999 ,000000000 .0001 x", ".651 .651 ,651387000 .0008 x"),
        ("January Janx Monx _2006 été", "August Janx Monx _2022 été"),
    ] {
        assert_eq!(t.format(layout), want, "{layout}");
    }
    assert_eq!(t.to_string(), "2022-08-09 20:04:05.651387 +0000 UTC");
    assert_eq!(Time::default().to_string(), "0001-01-01 00:00:00 +0000 UTC");
    let t = t.in_location(Location::Fixed(-(3 * 3600 + 30 * 60 + 15)));
    assert_eq!(t.format("15:04:05 -0700 MST -07:00:00"), "16:33:50 -0330 -0330 -03:30:15");
}

#[test]
fn arithmetic() {
    let t = Time::utc_date(2024, 2, 29, 23, 59, 59, 5);
    assert_eq!(t.add_date(1, 0, 0).format(RFC3339), "2025-03-01T23:59:59Z");
    assert_eq!(t.add_date(0, -1, 1).format(RFC3339), "2024-01-30T23:59:59Z");
    assert_eq!(t.truncate(Duration::MINUTE).format(RFC3339_NANO), "2024-02-29T23:59:00Z");
    assert_eq!(t.round(Duration::HOUR).format(RFC3339_NANO), "2024-03-01T00:00:00Z");
    assert_eq!((t + Duration(-10)).format(RFC3339_NANO), "2024-02-29T23:59:58.999999995Z");
    assert_eq!(t - Time::default(), Duration(i64::MAX));
    assert_eq!(Duration(-1_500_000_000).to_string(), "-1.5s");
    assert_eq!(Duration(1_500_000_000).round(Duration::SECOND), Duration::from_secs(2));
    assert_eq!(Duration(-1_499_999_999).round(Duration::SECOND), Duration::from_secs(-1));
}

#[test]
fn parses_like_go() {
    let f = |s: &str| parse_rfc3339(RFC3339, s).map(|t| t.utc().format(RFC3339_NANO));
    assert_eq!(f("2021-01-01T12:00:00.5Z").unwrap(), "2021-01-01T12:00:00.5Z");
    assert_eq!(f("2021-01-01T12:00:00-02:30").unwrap(), "2021-01-01T14:30:00Z");
    for (s, want) in [
        ("", r#"parsing time "" as "2006-01-02T15:04:05Z07:00": cannot parse "" as "2006""#),
        (
            "2021-01-01 12:00:00Z",
            r#"parsing time "2021-01-01 12:00:00Z" as "2006-01-02T15:04:05Z07:00": cannot parse " 12:00:00Z" as "T""#,
        ),
        ("2021-02-30T12:00:00Z", r#"parsing time "2021-02-30T12:00:00Z": day out of range"#),
        ("2021-13-30T12:00:00Z", r#"parsing time "2021-13-30T12:00:00Z": month out of range"#),
        ("2021-01-01T12:00:00Zx", r#"parsing time "2021-01-01T12:00:00Zx": extra text: "x""#),
    ] {
        assert_eq!(f(s).unwrap_err(), want);
    }
}
