use serde_json::{Value, json};

use super::*;

fn pair(name: &str, value: &str) -> LabelPair {
    LabelPair { name: name.to_owned(), value: value.to_owned() }
}

#[test]
fn fetch_query() {
    let f = |field: &str, label_pairs: &[LabelPair], empty_tags: &[&str], time_filter: &str, expected: &str| {
        let s = Series {
            measurement: "cpu".to_owned(),
            field: field.to_owned(),
            label_pairs: label_pairs.to_vec(),
            empty_tags: empty_tags.iter().map(|s| (*s).to_owned()).collect(),
        };
        assert_eq!(s.fetch_query(time_filter), expected);
    };

    f("value", &[pair("foo", "bar")], &[], "", r#"select "value" from "cpu" where "foo"::tag='bar'"#);

    f(
        "value",
        &[pair("foo", "bar"), pair("baz", "qux")],
        &[],
        "",
        r#"select "value" from "cpu" where "foo"::tag='bar' and "baz"::tag='qux'"#,
    );

    f(
        "value",
        &[pair("foo", "b'ar")],
        &[],
        "time >= now()",
        r#"select "value" from "cpu" where "foo"::tag='b\'ar' and time >= now()"#,
    );

    f(
        "value",
        &[pair("name", r"dev-mapper-centos\x2dswap.swap"), pair("state", "dev-mapp'er-c'en'tos")],
        &[],
        "time >= now()",
        r#"select "value" from "cpu" where "name"::tag='dev-mapper-centos\\x2dswap.swap' and "state"::tag='dev-mapp\'er-c\'en\'tos' and time >= now()"#,
    );

    f("value", &[], &[], "time >= now()", r#"select "value" from "cpu" where time >= now()"#);

    f("value", &[], &[], "", r#"select "value" from "cpu""#);

    f(
        "value1",
        &[],
        &["e1", "e2", "e3"],
        "",
        r#"select "value1" from "cpu" where "e1"::tag='' and "e2"::tag='' and "e3"::tag=''"#,
    );
}

#[test]
fn time_filter() {
    let f = |start, end, expected| assert_eq!(super::time_filter(start, end), expected);

    // no start and end filters
    f("", "", "");

    // missing end filter
    f("2020-01-01T20:07:00Z", "", "time >= '2020-01-01T20:07:00Z'");

    // missing start filter
    f("", "2020-01-01T21:07:00Z", "time <= '2020-01-01T21:07:00Z'");

    // both start and end filters
    f(
        "2020-01-01T20:07:00Z",
        "2020-01-01T21:07:00Z",
        "time >= '2020-01-01T20:07:00Z' and time <= '2020-01-01T21:07:00Z'",
    );
}

#[test]
fn get_series_command() {
    let f = |filter_series: &str, filter_time: &str, expected: &str| {
        let c = Client {
            filter_time: filter_time.to_owned(),
            filter_series: filter_series.to_owned(),
            ..Client::default()
        };
        assert_eq!(c.get_series_command(), expected);
    };

    let time = "time >= '2020-01-01T20:07:00Z'";
    f("", "", "show series");
    f("from cpu", "", "show series from cpu");
    f("from cpu where arch='x86'", "", "show series from cpu where arch='x86'");
    f("", time, "show series where time >= '2020-01-01T20:07:00Z'");
    f("from cpu", time, "show series from cpu where time >= '2020-01-01T20:07:00Z'");
    f("from cpu where arch='x86'", time, "show series from cpu where arch='x86' AND time >= '2020-01-01T20:07:00Z'");
    f(
        "from cpu where arch='x86' AND hostname='host_2753'",
        time,
        "show series from cpu where arch='x86' AND hostname='host_2753' AND time >= '2020-01-01T20:07:00Z'",
    );
}

#[test]
fn series_unmarshal() {
    let f = |s: &str, measurement: &str, label_pairs: &[LabelPair]| {
        let expected =
            Series { measurement: measurement.to_owned(), label_pairs: label_pairs.to_vec(), ..Series::default() };
        assert_eq!(Series::unmarshal(s).unwrap(), expected, "{s}");
    };

    f("cpu", "cpu", &[]);

    f("cpu,host=localhost", "cpu", &[pair("host", "localhost")]);

    f("cpu,host=localhost,instance=instance", "cpu", &[pair("host", "localhost"), pair("instance", "instance")]);

    f(r"fo\,bar\=baz,x\=\b=\\a\,\=\q\ ", "fo,bar=baz", &[pair(r"x=\b", r"\a,=\q ")]);

    f(
        "cpu,host=192.168.0.1,instance=fe80::fdc8:5e36:c2c6:baac%utun1",
        "cpu",
        &[pair("host", "192.168.0.1"), pair("instance", "fe80::fdc8:5e36:c2c6:baac%utun1")],
    );

    f(
        r"cpu,db=db1,host=localhost,server=host\=localhost\ user\=user\ ",
        "cpu",
        &[pair("db", "db1"), pair("host", "localhost"), pair("server", "host=localhost user=user ")],
    );
}

#[test]
fn series_unmarshal_of_odd_keys() {
    let err = format!("{:#}", Series::unmarshal("cpu,host").unwrap_err());
    assert_eq!(err, "failed to unmarhsal tags: missing tag value for \"host\"");
    let pairs = |s: &str| Series::unmarshal(s).unwrap().label_pairs;
    assert_eq!(pairs("cpu,a=,b=1"), [pair("b", "1")]);
    assert_eq!(pairs("cpu,b=1,a="), []);
    assert_eq!(pairs("cpu,é=\\é\\"), [pair("é", "\\é\\")]);
}

#[test]
fn to_float64_failure() {
    let f = |v: Value| assert!(to_float64(&v).is_err(), "{v}");
    f(json!("text"));
    f(Value::Null);
}

#[test]
fn to_float64_success() {
    let f = |v: Value, expected: f64| assert_eq!(to_float64(&v).unwrap(), expected, "{v}");
    f(json!("123.4"), 123.4);
    f(json!(123.4f64), 123.4);
    f(json!(12f32), 12.0);
    f(json!(123), 123.0);
    f(json!(true), 1.0);
    f(json!(false), 0.0);
    // json.Number
    f(serde_json::from_str("123456.789").unwrap(), 123456.789);
    f(serde_json::from_str("18446744073709551616").unwrap(), 18446744073709551616.0);
}

fn chunks(body: &'static str) -> ChunkedResponse {
    let chunks = ChunkedReader::new(Box::new(body.as_bytes()), crate::secrets::Masker::default());
    ChunkedResponse { chunks, command: "select".to_owned(), field: "f".to_owned() }
}

#[test]
fn reads_chunks() {
    let mut r = chunks(concat!(
        r#"{"results":[{"series":[{"name":"m","columns":["time","f"],"values":[["1970-01-01T00:00:01.5Z",1.5],["1970-01-01T00:00:02Z",2]]}]}]}"#,
        "\n",
        r#"{"results":[{"statement_id":0}]} {"results":null}"#
    ));
    assert_eq!(r.next().unwrap(), Some((vec![1500, 2000], vec![1.5, 2.0])));
    assert_eq!(r.next().unwrap(), Some((vec![], vec![])));
    assert_eq!(r.next().unwrap_err().to_string(), "unexpected number of results in response: 0");
    assert_eq!(r.next().unwrap(), None);

    let err = |body| format!("{:#}", chunks(body).next().unwrap_err());
    assert_eq!(err(r#"{"error":"oops"}"#), "response error for select: oops");
    assert_eq!(err(r#"{"results":[{"error":"oops"}]}"#), "response error for select: oops");
    assert_eq!(err("{\"results\": panic: out of memory\n"), "{\"results\": panic: out of memory");
    let row = |columns: &str, values: &str| {
        let body = format!(r#"{{"results":[{{"series":[{{"columns":{columns},"values":[{values}]}}]}}]}}"#);
        err(body.leak())
    };
    assert_eq!(row(r#"["time"]"#, r#"["x"]"#), "response doesn't contain field \"f\"");
    assert_eq!(row(r#"["time"]"#, r#"["x",1]"#), "got 2 values for 1 columns of \"\"");
    assert_eq!(
        row(r#"["time","f"]"#, r#"["1970-01-01T00:00:02Z",1],["1970-01-01T00:00:03Z"]"#),
        "got 2 timestamps for 1 values"
    );
    assert_eq!(row(r#"["time","f"]"#, "[1,1]"), "unexpected value 1; expecting a string");
    let converted = row(r#"["time","f"]"#, r#"["1970-01-01T00:00:02Z",null]"#);
    assert_eq!(converted, "failed to convert value \"f\".0 to float64: unexpected value type <nil>");
}
