use super::*;

fn request(s: &str) -> Request {
    Request::new("GET", &format!("http://foo.bar/baz?s={}", crate::url::query_escape(s))).unwrap()
}

#[test]
fn get_query_arg_or_header() {
    let f = |url: &str, header: &str, body: &str, expected: &str| {
        let mut r = Request::new("POST", url)
            .unwrap()
            .with_header("Content-Type", "application/x-www-form-urlencoded")
            .with_body(body);
        if !header.is_empty() {
            r.headers.set("X-Foo", header);
        }
        assert_eq!(super::get_query_arg_or_header(&r, "foo", "X-Foo"), expected);
        let mut data = String::new();
        std::io::Read::read_to_string(&mut r.body, &mut data).unwrap();
        assert_eq!(data, body);
    };

    // missing value
    f("http://foo.bar/baz", "", "", "");
    // value from query arg
    f("http://foo.bar/baz?foo=bar", "", "", "bar");
    // value from header
    f("http://foo.bar/baz", "bar", "", "bar");
    // query arg takes precedence over header
    f("http://foo.bar/baz?foo=bar", "baz", "", "bar");
    // the value isn't read from the request body
    f("http://foo.bar/baz", "", "foo=bar", "");
    f("http://foo.bar/baz?foo=x", "", "foo=bar", "x");
    f("http://foo.bar/baz", "y", "foo=bar", "y");
}

#[test]
fn get_duration_success() {
    let f = |s: &str, expected: i64| {
        let mut r = request(s);
        // Verify defaultValue
        assert_eq!(get_duration(&mut r, "foo", 123456).unwrap(), 123456);
        // Verify dExpected
        assert_eq!(get_duration(&mut r, "s", 123).unwrap(), expected, "{s}");
    };

    f("1.234", 1234);
    f("1.23ms", 1);
    f("1.23s", 1230);
    f("2s56ms", 2056);
    f("2s-5ms", 1995);
    f("5m3.5s", 303500);
    f("2h", 7200000);
    f("1d", 24 * 3600 * 1000);
    f("7d5h4m3s534ms", 623043534);
}

#[test]
fn get_duration_error() {
    let f = |s: &str| assert!(get_duration(&mut request(s), "s", 123).is_err(), "{s}");

    // Negative durations aren't supported
    f("-1.234");
    // Invalid duration
    f("foo");
    // Invalid suffix
    f("1md");
}

#[test]
fn get_time_success() {
    let f = |s: &str, expected: i64| {
        let mut r = request(s);
        // Verify defaultValue
        assert_eq!(get_time(&mut r, "foo", 123456).unwrap(), 123000);
        // Verify timestampExpected
        assert_eq!(get_time(&mut r, "s", 123).unwrap(), expected, "{s}");
    };

    f("2019Z", 1546300800000);
    f("2019-01Z", 1546300800000);
    f("2019-02Z", 1548979200000);
    f("2019-02-01Z", 1548979200000);
    f("2019-02-02Z", 1549065600000);
    f("2019-02-02T00Z", 1549065600000);
    f("2019-02-02T01Z", 1549069200000);
    f("2019-02-02T01:00Z", 1549069200000);
    f("2019-02-02T01:01Z", 1549069260000);
    f("2019-02-02T01:01:00Z", 1549069260000);
    f("2019-02-02T01:01:01Z", 1549069261000);
    f("2020-02-21T16:07:49.433Z", 1582301269433);
    f("2019-07-07T20:47:40+03:00", 1562521660000);
    f("-292273086-05-16T16:47:06Z", MIN_TIME_MSECS);
    f("292277025-08-18T07:12:54.999999999Z", MAX_TIME_MSECS);
    f("1562529662.324", 1562529662324);
    f("1223372036.855", 1223372036855);
    // relative duration that resolves to a timestamp before 1970
    f("-9223372036.854", MIN_TIME_MSECS);
}

#[test]
fn get_time_error() {
    let f = |s: &str| assert!(get_time(&mut request(s), "s", 123).is_err(), "{s}");

    f("foo");
    f("foo1");
    f("1245-5");
    f("2022-x7");
    f("2022-02-x7");
    f("2022-02-02Tx7");
    f("2022-02-02T00:x7");
    f("2022-02-02T00:00:x7");
    f("2022-02-02T00:00:00a");
    f("2019-07-07T20:01:02Zisdf");
    f("2019-07-07T20:47:40+03:00123");
    f("-292273086-05-16T16:47:07Z");
    f("292277025-08-18T07:12:54.999999998Z");
    f("123md");
    f("-12.3md");
    // relative duration outside the allowed range
    f("-9223372036.855");
}

#[test]
fn check_url_success() {
    let f = |url: &str| check_url(url).unwrap();

    f("http://victoriametrics.com");
    f("https://victoriametrics.com");
}

#[test]
fn check_url_failure() {
    let f = |url: &str| assert!(check_url(url).is_err(), "{url}");

    // empty url
    f("");
    // no schema
    f("127.0.0.1:8880");
}
