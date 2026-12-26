// Generated from lib/protoparser/csvimport/parser_test.go.
use super::*;
use crate::protoparser::rows::{OwnedRow, owned_row, owned_rows};

#[test]
fn rows_unmarshal_failure() {
    let f = |format: &str, s: &str| {
        let cds = parse_column_descriptors(format).unwrap();
        let mut rs = Rows::default();
        rs.unmarshal_csv(s.as_bytes(), &cds);
        assert!(rs.is_empty(), "unexpected rows for {format} {s:?}");
    };
    f("1:metric:foo,2:time:rfc3339", "234,foobar");
    f("1:metric:foo,2:time:unix_s", "234,foobar");
    f("1:metric:foo,2:time:unix_ms", "234,foobar");
    f("1:metric:foo,2:time:unix_ns", "234,foobar");
    f("1:metric:foo,2:time:custom:foobar", "234,234");
    f("1:metric:foo,2:time:unix_s", "1,12345678901234567");
    f("3:metric:aaa", "123,456");
    f("1:metric:foo,2:label:bar", "123");
    f("1:label:foo,2:metric:bar", "aaa");
    f("1:metric:foo", "12foobar");
}

#[test]
fn rows_unmarshal_success() {
    let f = |format: &str, s: &str, want: &[OwnedRow]| {
        let cds = parse_column_descriptors(format).unwrap();
        let mut rs = Rows::default();
        rs.unmarshal_csv(s.as_bytes(), &cds);
        assert_eq!(owned_rows(&rs), want, "{format} {s:?}");
        // Unmarshal rows the second time
        rs.unmarshal_csv(s.as_bytes(), &cds);
        assert_eq!(owned_rows(&rs), want, "{format} {s:?}");
    };
    f("1:metric:foo", "", &[]);
    f("1:metric:foo", "123", &[owned_row("foo", &[], 123.0, 0)]);
    f(
        "1:metric:foo,2:time:unix_s,3:label:foo,4:label:bar",
        "123,456,xxx,yy",
        &[owned_row("foo", &[("foo", "xxx"), ("bar", "yy")], 123.0, 456000)],
    );
    f(
        "2:metric:bar,1:metric:foo,3:label:foo,4:label:bar,5:time:custom:2006-01-02 15:04:05.999Z",
        r#""2.34",5.6,"foo"",bar","aa",2015-08-10 20:04:40.123Z"#,
        &[
            owned_row("foo", &[("foo", r#"foo",bar"#), ("bar", "aa")], 2.34, 1439237080123),
            owned_row("bar", &[("foo", r#"foo",bar"#), ("bar", "aa")], 5.6, 1439237080123),
        ],
    );
    f(
        "2:label:symbol,3:time:custom:2006-01-02 15:04:05.999Z,4:metric:bid,5:metric:ask",
        r#"
		"aaa","AUDCAD","2015-08-10 00:00:01.000Z",0.9725,0.97273
		"aaa","AUDCAD","2015-08-10 00:00:02.000Z",0.97253,0.97276
		"#,
        &[
            owned_row("bid", &[("symbol", "AUDCAD")], 0.9725, 1439164801000),
            owned_row("ask", &[("symbol", "AUDCAD")], 0.97273, 1439164801000),
            owned_row("bid", &[("symbol", "AUDCAD")], 0.97253, 1439164802000),
            owned_row("ask", &[("symbol", "AUDCAD")], 0.97276, 1439164802000),
        ],
    );
    f("1:metric:foo", "123,456,foo,bar", &[owned_row("foo", &[], 123.0, 0)]);
    f("2:metric:foo", "123,-45.6,foo,bar", &[owned_row("foo", &[], -45.6, 0)]);
    f(
        "1:metric:foo,2:metric:bar,3:metric:baz,4:metric:quux",
        "1,,,2",
        &[owned_row("foo", &[], 1.0, 0), owned_row("quux", &[], 2.0, 0)],
    );
    f("1:metric:foo,2:metric:bar", "123,", &[owned_row("foo", &[], 123.0, 0)]);
    f("1:metric:foo,2:metric:bar,3:label:xx", ",,abc", &[]);
    f("1:metric:foo,2:label:bar,3:label:baz,4:label:xxx", "123,x,,", &[owned_row("foo", &[("bar", "x")], 123.0, 0)]);
    f("1:metric:foo,2:label:bar,3:label:baz,4:label:xxx", "123,,,", &[owned_row("foo", &[], 123.0, 0)]);
    f(
        "1:label:mytest,2:time:rfc3339,3:metric:M10,4:metric:M20,5:metric:M30,6:metric:M40,7:metric:M50,8:metric:M60",
        "test,2022-12-25T16:57:12+01:00,10,20,30,,,60,70,80",
        &[
            owned_row("M10", &[("mytest", "test")], 10.0, 1671983832000),
            owned_row("M20", &[("mytest", "test")], 20.0, 1671983832000),
            owned_row("M30", &[("mytest", "test")], 30.0, 1671983832000),
            owned_row("M60", &[("mytest", "test")], 60.0, 1671983832000),
        ],
    );
    f(
        "1:label:mytest,2:time:rfc3339,3:metric:M10,4:metric:M20,5:metric:M30,6:metric:M40,7:metric:M50,8:metric:M60",
        "test,2022-12-25T16:57:12.000+01:00,10,20,30,,,60,70,80",
        &[
            owned_row("M10", &[("mytest", "test")], 10.0, 1671983832000),
            owned_row("M20", &[("mytest", "test")], 20.0, 1671983832000),
            owned_row("M30", &[("mytest", "test")], 30.0, 1671983832000),
            owned_row("M60", &[("mytest", "test")], 60.0, 1671983832000),
        ],
    );
}

#[test]
fn header_detection() {
    let f = |format: &str, s: &str, want: &[OwnedRow]| {
        let cds = parse_column_descriptors(format).unwrap();
        let mut rs = Rows::default();
        rs.unmarshal_csv_detect_header(s.as_bytes(), &cds);
        assert_eq!(owned_rows(&rs), want, "{format} {s:?}");
        // Unmarshal rows the second time
        rs.unmarshal_csv_detect_header(s.as_bytes(), &cds);
        assert_eq!(owned_rows(&rs), want, "{format} {s:?}");
    };
    f(
        "1:metric:foo",
        r#"value
123"#,
        &[owned_row("foo", &[], 123.0, 0)],
    );
    f(
        "1:metric:foo",
        r#"foo
42"#,
        &[owned_row("foo", &[], 42.0, 0)],
    );
    f(
        "1:metric:foo,2:time:unix_s",
        r#"value,timestamp
123,456"#,
        &[owned_row("foo", &[], 123.0, 456000)],
    );
    f(
        "1:metric:foo,2:time:unix_ms",
        r#"value,timestamp
10,2000"#,
        &[owned_row("foo", &[], 10.0, 2000)],
    );
    f(
        "1:metric:foo,2:time:rfc3339",
        r#"value,timestamp
10,2024-01-01T00:00:00Z"#,
        &[owned_row("foo", &[], 10.0, 1704067200000)],
    );
    f(
        "1:label:host,2:metric:cpu,3:time:unix_s",
        r#"host,value,timestamp
myhost,99.5,1000"#,
        &[owned_row("cpu", &[("host", "myhost")], 99.5, 1000000)],
    );
    f(
        "1:metric:foo,2:time:unix_s",
        r#"value,timestamp
10,100
20,200
30,300"#,
        &[
            owned_row("foo", &[], 10.0, 100000),
            owned_row("foo", &[], 20.0, 200000),
            owned_row("foo", &[], 30.0, 300000),
        ],
    );
    f(
        "1:metric:bid,2:metric:ask,3:time:unix_s",
        r#"bid,ask,timestamp
1.5,1.6,1000"#,
        &[owned_row("bid", &[], 1.5, 1000000), owned_row("ask", &[], 1.6, 1000000)],
    );
    f(
        "1:metric:foo,2:metric:bar",
        r#"123,count
1,2"#,
        &[owned_row("foo", &[], 1.0, 0), owned_row("bar", &[], 2.0, 0)],
    );
    f("1:metric:foo,2:time:unix_s", "value,timestamp", &[]);
    f(
        "3:metric:foo",
        r#"a,b,value
a,b,123"#,
        &[owned_row("foo", &[], 123.0, 0)],
    );
    f("1:metric:foo,2:time:unix_s", "123,456", &[owned_row("foo", &[], 123.0, 456000)]);
    f(
        "1:metric:foo",
        r#"123
456"#,
        &[owned_row("foo", &[], 123.0, 0), owned_row("foo", &[], 456.0, 0)],
    );
    f("1:metric:foo,2:time:rfc3339", "123,2024-01-01T00:00:00Z", &[owned_row("foo", &[], 123.0, 1704067200000)]);
    f(
        "1:label:host,2:metric:foo,3:time:unix_s",
        r#"myhost,42,1000
otherhost,99,2000"#,
        &[
            owned_row("foo", &[("host", "myhost")], 42.0, 1000000),
            owned_row("foo", &[("host", "otherhost")], 99.0, 2000000),
        ],
    );
    f(
        "1:label:status,2:metric:count,3:time:unix_s",
        "404,100,1704067200",
        &[owned_row("count", &[("status", "404")], 100.0, 1704067200000)],
    );
    f("1:metric:foo", "", &[]);
    f("1:metric:foo", "69", &[owned_row("foo", &[], 69.0, 0)]);
}

#[test]
fn unmarshal_backward_compatibility() {
    let f = |format: &str, s: &str, want: &[OwnedRow]| {
        let cds = parse_column_descriptors(format).unwrap();
        let mut rs = Rows::default();
        rs.unmarshal_csv(s.as_bytes(), &cds);
        assert_eq!(owned_rows(&rs), want, "{format} {s:?}");
        // Unmarshal rows the second time
        rs.unmarshal_csv(s.as_bytes(), &cds);
        assert_eq!(owned_rows(&rs), want, "{format} {s:?}");
    };
    f("1:metric:foo,2:time:unix_s", "123,456", &[owned_row("foo", &[], 123.0, 456000)]);
    f(
        "1:metric:foo",
        r#"10
20
30"#,
        &[owned_row("foo", &[], 10.0, 0), owned_row("foo", &[], 20.0, 0), owned_row("foo", &[], 30.0, 0)],
    );
    f(
        "1:label:env,2:metric:m,3:time:unix_s",
        r#"prod,42,1000
staging,99,2000"#,
        &[owned_row("m", &[("env", "prod")], 42.0, 1000000), owned_row("m", &[("env", "staging")], 99.0, 2000000)],
    );
}

#[test]
fn export_import_round_trip() {
    let cds = parse_column_descriptors("1:label:host,2:metric:cpu,3:time:unix_s").unwrap();
    // Simulated export output: header + data rows
    let exported = "host,value,timestamp\nserver1,85.5,1704067200\nserver2,92.3,1704067200\nserver1,88.1,1704067260";
    let mut rs = Rows::default();
    rs.unmarshal_csv_detect_header(exported.as_bytes(), &cds);
    let want = [
        owned_row("cpu", &[("host", "server1")], 85.5, 1704067200000),
        owned_row("cpu", &[("host", "server2")], 92.3, 1704067200000),
        owned_row("cpu", &[("host", "server1")], 88.1, 1704067260000),
    ];
    assert_eq!(owned_rows(&rs), want);
    // Without header detection the header line is an invalid row; the data rows are still parsed.
    rs.unmarshal_csv(exported.as_bytes(), &cds);
    assert_eq!(rs.len(), 3);
}
