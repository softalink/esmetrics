use super::*;

fn split(start: &str, end: &str, step: &str, time_reverse: bool) -> Result<Vec<Range>> {
    let parse = |s| Time::parse_rfc3339(s).unwrap();
    split_date_range(parse(start), parse(end), step, time_reverse)
}

fn check(start: &str, end: &str, step: &str, time_reverse: bool, expected: &[[&str; 2]]) {
    let expected: Vec<Range> = expected.iter().map(|r| r.map(|s| Time::parse_rfc3339(s).unwrap())).collect();
    assert_eq!(split(start, end, step, time_reverse).unwrap(), expected, "{start} - {end} {step}");
}

#[test]
fn split_date_range_failure() {
    // validates start is before end
    assert!(split("2022-02-01T00:00:00Z", "2022-01-01T00:00:00Z", STEP_MONTH, false).is_err());
    // validates granularity value
    assert!(split("2022-01-01T00:00:00Z", "2022-02-01T00:00:00Z", "non-existent-format", false).is_err());
}

#[test]
fn split_date_range_success() {
    // month chunking
    check(
        "2022-01-03T11:11:11Z",
        "2022-03-03T12:12:12Z",
        STEP_MONTH,
        false,
        &[
            ["2022-01-03T11:11:11Z", "2022-01-31T23:59:59.999999999Z"],
            ["2022-02-01T00:00:00Z", "2022-02-28T23:59:59.999999999Z"],
            ["2022-03-01T00:00:00Z", "2022-03-03T12:12:12Z"],
        ],
    );
    // daily chunking
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-05T12:12:12Z",
        STEP_DAY,
        false,
        &[
            ["2022-01-03T11:11:11Z", "2022-01-04T11:11:11Z"],
            ["2022-01-04T11:11:11Z", "2022-01-05T11:11:11Z"],
            ["2022-01-05T11:11:11Z", "2022-01-05T12:12:12Z"],
        ],
    );
    // hourly chunking
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-03T14:14:14Z",
        STEP_HOUR,
        false,
        &[
            ["2022-01-03T11:11:11Z", "2022-01-03T12:11:11Z"],
            ["2022-01-03T12:11:11Z", "2022-01-03T13:11:11Z"],
            ["2022-01-03T13:11:11Z", "2022-01-03T14:11:11Z"],
            ["2022-01-03T14:11:11Z", "2022-01-03T14:14:14Z"],
        ],
    );
    // month chunking with one day time range
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-04T12:12:12Z",
        STEP_MONTH,
        false,
        &[["2022-01-03T11:11:11Z", "2022-01-04T12:12:12Z"]],
    );
    // month chunking with same day time range
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-03T12:12:12Z",
        STEP_MONTH,
        false,
        &[["2022-01-03T11:11:11Z", "2022-01-03T12:12:12Z"]],
    );
    // month chunking with one month and two days range
    check(
        "2022-01-03T11:11:11Z",
        "2022-02-03T00:00:00Z",
        STEP_MONTH,
        false,
        &[["2022-01-03T11:11:11Z", "2022-01-31T23:59:59.999999999Z"], ["2022-02-01T00:00:00Z", "2022-02-03T00:00:00Z"]],
    );
    // week chunking with not full week
    check(
        "2023-07-30T00:00:00Z",
        "2023-08-05T23:59:59.999999999Z",
        STEP_WEEK,
        false,
        &[["2023-07-30T00:00:00Z", "2023-08-05T23:59:59.999999999Z"]],
    );
    // week chunking with start of the week and end of the week
    check(
        "2023-07-30T00:00:00Z",
        "2023-08-06T00:00:00Z",
        STEP_WEEK,
        false,
        &[["2023-07-30T00:00:00Z", "2023-08-06T00:00:00Z"]],
    );
    // week chunking with next one day week
    check(
        "2023-07-30T00:00:00Z",
        "2023-08-07T01:12:00Z",
        STEP_WEEK,
        false,
        &[["2023-07-30T00:00:00Z", "2023-08-06T00:00:00Z"], ["2023-08-06T00:00:00Z", "2023-08-07T01:12:00Z"]],
    );
    // week chunking with month and not full week representation
    check(
        "2023-07-30T00:00:00Z",
        "2023-09-01T01:12:00Z",
        STEP_WEEK,
        false,
        &[
            ["2023-07-30T00:00:00Z", "2023-08-06T00:00:00Z"],
            ["2023-08-06T00:00:00Z", "2023-08-13T00:00:00Z"],
            ["2023-08-13T00:00:00Z", "2023-08-20T00:00:00Z"],
            ["2023-08-20T00:00:00Z", "2023-08-27T00:00:00Z"],
            ["2023-08-27T00:00:00Z", "2023-09-01T01:12:00Z"],
        ],
    );
}

#[test]
fn split_date_range_reverse_failure() {
    // validates start is before end
    assert!(split("2022-02-01T00:00:00Z", "2022-01-01T00:00:00Z", STEP_MONTH, true).is_err());
    // validates granularity value
    assert!(split("2022-01-01T00:00:00Z", "2022-02-01T00:00:00Z", "non-existent-format", true).is_err());
}

#[test]
fn split_date_range_reverse_success() {
    // month chunking
    check(
        "2022-01-03T11:11:11Z",
        "2022-03-03T12:12:12Z",
        STEP_MONTH,
        true,
        &[
            ["2022-03-01T00:00:00Z", "2022-03-03T12:12:12Z"],
            ["2022-02-01T00:00:00Z", "2022-02-28T23:59:59.999999999Z"],
            ["2022-01-03T11:11:11Z", "2022-01-31T23:59:59.999999999Z"],
        ],
    );
    // daily chunking
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-05T12:12:12Z",
        STEP_DAY,
        true,
        &[
            ["2022-01-05T11:11:11Z", "2022-01-05T12:12:12Z"],
            ["2022-01-04T11:11:11Z", "2022-01-05T11:11:11Z"],
            ["2022-01-03T11:11:11Z", "2022-01-04T11:11:11Z"],
        ],
    );
    // hourly chunking
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-03T14:14:14Z",
        STEP_HOUR,
        true,
        &[
            ["2022-01-03T14:11:11Z", "2022-01-03T14:14:14Z"],
            ["2022-01-03T13:11:11Z", "2022-01-03T14:11:11Z"],
            ["2022-01-03T12:11:11Z", "2022-01-03T13:11:11Z"],
            ["2022-01-03T11:11:11Z", "2022-01-03T12:11:11Z"],
        ],
    );
    // month chunking with one day time range
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-04T12:12:12Z",
        STEP_MONTH,
        true,
        &[["2022-01-03T11:11:11Z", "2022-01-04T12:12:12Z"]],
    );
    // month chunking with same day time range
    check(
        "2022-01-03T11:11:11Z",
        "2022-01-03T12:12:12Z",
        STEP_MONTH,
        true,
        &[["2022-01-03T11:11:11Z", "2022-01-03T12:12:12Z"]],
    );
    // month chunking with one month and two days range
    check(
        "2022-01-03T11:11:11Z",
        "2022-02-03T00:00:00Z",
        STEP_MONTH,
        true,
        &[["2022-02-01T00:00:00Z", "2022-02-03T00:00:00Z"], ["2022-01-03T11:11:11Z", "2022-01-31T23:59:59.999999999Z"]],
    );
    // week chunking with not full week
    check(
        "2023-07-30T00:00:00Z",
        "2023-08-05T23:59:59.999999999Z",
        STEP_WEEK,
        true,
        &[["2023-07-30T00:00:00Z", "2023-08-05T23:59:59.999999999Z"]],
    );
    // week chunking with start of the week and end of the week
    check(
        "2023-07-30T00:00:00Z",
        "2023-08-06T00:00:00Z",
        STEP_WEEK,
        true,
        &[["2023-07-30T00:00:00Z", "2023-08-06T00:00:00Z"]],
    );
    // week chunking with next one day week
    check(
        "2023-07-30T00:00:00Z",
        "2023-08-07T01:12:00Z",
        STEP_WEEK,
        true,
        &[["2023-08-06T00:00:00Z", "2023-08-07T01:12:00Z"], ["2023-07-30T00:00:00Z", "2023-08-06T00:00:00Z"]],
    );
    // week chunking with month and not full week representation
    check(
        "2023-07-30T00:00:00Z",
        "2023-09-01T01:12:00Z",
        STEP_WEEK,
        true,
        &[
            ["2023-08-27T00:00:00Z", "2023-09-01T01:12:00Z"],
            ["2023-08-20T00:00:00Z", "2023-08-27T00:00:00Z"],
            ["2023-08-13T00:00:00Z", "2023-08-20T00:00:00Z"],
            ["2023-08-06T00:00:00Z", "2023-08-13T00:00:00Z"],
            ["2023-07-30T00:00:00Z", "2023-08-06T00:00:00Z"],
        ],
    );
}
