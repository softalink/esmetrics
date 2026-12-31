use std::sync::Arc;

use esm_http::httpserver::{Request, ResponseWriter};
use esm_promql::searchutil::Deadline;

use super::render_handler;
use crate::graphite::storage::GraphiteStorage;
use crate::graphite::test_storage::TestStorage;
use crate::graphite::time::{MSECS_PER_DAY, parse_interval as interval_of, parse_time as time_of};

#[test]
fn parse_interval_success() {
    let f = |s: &str, expected: f64| {
        let interval = interval_of(s).unwrap_or_else(|e| panic!("unexpected error in parse_interval({s}): {e}"));
        assert_eq!(interval, expected as i64, "unexpected result for parse_interval({s})");
    };
    f(r"1ms", 1.0);
    f(r"-10.5ms", -10.0);
    f(r"+5.5s", 5500.0);
    f(r"7.85s", 7850.0);
    f(r"-7.85sec", -7850.0);
    f(r"-7.85secs", -7850.0);
    f(r"5seconds", 5000.0);
    f(r"10min", 10.0 * 60.0 * 1000.0);
    f(r"10 mins", 10.0 * 60.0 * 1000.0);
    f(r" 10  mins ", 10.0 * 60.0 * 1000.0);
    f(r"10m", 10.0 * 60.0 * 1000.0);
    f(r"-10.5min", -10.5 * 60.0 * 1000.0);
    f(r"-10.5m", -10.5 * 60.0 * 1000.0);
    f(r"3minutes", 3.0 * 60.0 * 1000.0);
    f(r"3h", 3.0 * 3600.0 * 1000.0);
    f(r"-4.5hour", -4.5 * 3600.0 * 1000.0);
    f(r"7hours", 7.0 * 3600.0 * 1000.0);
    f(r"5d", 5.0 * 24.0 * 3600.0 * 1000.0);
    f(r"-3.5days", -3.5 * 24.0 * 3600.0 * 1000.0);
    f(r"0.5w", 0.5 * 7.0 * 24.0 * 3600.0 * 1000.0);
    f(r"10weeks", 10.0 * 7.0 * 24.0 * 3600.0 * 1000.0);
    f(r"2months", 2.0 * 30.0 * 24.0 * 3600.0 * 1000.0);
    f(r"2mo", 2.0 * 30.0 * 24.0 * 3600.0 * 1000.0);
    f(r"1.2y", 1.2 * 365.0 * 24.0 * 3600.0 * 1000.0);
    f(r"-3years", -3.0 * 365.0 * 24.0 * 3600.0 * 1000.0);
}

#[test]
fn parse_interval_error() {
    for s in ["", "foo", r"'1minute'", r"123"] {
        assert!(interval_of(s).is_err(), "expecting non-nil error for parse_interval({s})");
    }
}

#[test]
fn parse_time_success() {
    let start = esm_runtime::clock::now_nanos() / 1_000_000;
    let f = |s: &str, expected: i64| {
        let ts = time_of(start, s).unwrap_or_else(|e| panic!("unexpected error from parse_time({s}): {e}"));
        assert_eq!(ts, expected, "unexpected timestamp returned from parse_time({s})");
    };
    f("now", start);
    f("today", start - start % MSECS_PER_DAY);
    f("yesterday", start - (start % MSECS_PER_DAY) - MSECS_PER_DAY);
    f("1234567890", 1_234_567_890_000);
    f("18:36_20210223", 1_614_105_360_000);
    f("20210223", 1_614_038_400_000);
    f("02/23/21", 1_614_038_400_000);
    f("2021-02-23", 1_614_038_400_000);
    f("2021-02-23T18:36:12Z", 1_614_105_372_000);
    f("-3hours", start - 3 * 3600 * 1000);
    f("1.5minutes", start + 90 * 1000);
    // Further layouts of the parser.
    f("18:3620210223", 1_614_105_360_000);
    f("6:36  20210223", 1_614_062_160_000);
    f("2021-02-23T18:36:12.5+01:00", 1_614_101_772_500);
}

#[test]
fn parse_time_failure() {
    let now = esm_runtime::clock::now_nanos() / 1_000_000;
    for s in ["", "foobar", "1235aafb", "2021-13-01", "2021-02-30", "24:00_20210101"] {
        assert!(time_of(now, s).is_err(), "expecting non-nil error for parse_time({s})");
    }
}

fn render(target: &str) -> anyhow::Result<String> {
    let storage: Arc<dyn GraphiteStorage> =
        TestStorage::with_series(&[("b;x=<y>", &[(120_000, 1.5)]), ("a", &[(130_000, 2.0)])]);
    let mut r = Request::new("GET", target)?;
    let mut w = ResponseWriter::recorder();
    render_handler(&storage, &Deadline::default(), 1_000_000_000_000, &mut w, &mut r)?;
    Ok(String::from_utf8(w.body().to_vec())?)
}

#[test]
fn render_json() {
    assert_eq!(
        render("/render?format=json&target=*&from=120&until=140&jsonp=f").unwrap(),
        concat!(
            r#"f([{"target":"a","tags":{"name":"a"},"datapoints":[[null,120],[2,130]]},"#,
            r#"{"target":"b","tags":{"name":"b","x":"\u003cy>"},"datapoints":[[1.5,120],[null,130]]}])"#
        )
    );
    // Errors during the evaluation are part of the response.
    let body = render("/render?format=json&target=areaBetween(group(a,a))&from=120&until=140").unwrap();
    assert!(body.starts_with("{\"error\":\""), "{body}");
    // Go leaves the callback open here, which is a syntax error for the client.
    let body = render("/render?format=json&target=areaBetween(group(a,a))&from=120&until=140&jsonp=f").unwrap();
    assert!(body.starts_with("f({\"error\":\"") && body.ends_with("\"})"), "{body}");
    let err = |target: &str| format!("{:#}", render(target).unwrap_err());
    assert_eq!(err("/render"), "unsupported format=\"\"; supported values: json");
    assert_eq!(
        err("/render?format=json&target=foo()&from=120&until=140"),
        "cannot eval target=\"foo()\": unknown function \"foo\""
    );
    assert_eq!(err("/render?format=json&maxDataPoints=0"), "maxDataPoints must be greater than 0; got 0.000000");
}

/// The expected body is the output of Go's template for the same series.
#[test]
fn render_response_is_the_bytes_of_the_go_template() {
    let mut s = crate::graphite::series::Series::new(
        "n\u{1}".to_owned(),
        crate::graphiteql::Expr::None,
        vec![1500, 2000, 3000],
        vec![1e21, 1e-7, f64::INFINITY],
        1,
    );
    s.tags = [("b", "2"), ("a", "<")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    assert_eq!(
        super::render_json_response(crate::graphite::source::single_series(s), ""),
        r#"[{"target":"n\u0001","tags":{"a":"\u003c","b":"2"},"datapoints":[[1000000000000000000000,1],[0.0000001,2],[null,3]]}]"#
    );
}
