//! JSON requests decoded as Go's `encoding/json` does; the expectations are Go's output.
use esm_protocol::protoparser::datadogv1::{Point as P1, Request as V1};
use esm_protocol::protoparser::datadogv2::Request as V2;
use esm_protocol::protoparser::opentelemetry::firehose;

fn v1(s: impl AsRef<[u8]>) -> V1 {
    V1::unmarshal(s.as_ref()).unwrap_or_else(|e| panic!("{e:#}"))
}

fn v2(s: impl AsRef<[u8]>) -> V2 {
    V2::unmarshal_json(s.as_ref()).unwrap_or_else(|e| panic!("{e:#}"))
}

fn nested(n: usize) -> String {
    format!("{}{}", "[".repeat(n), "]".repeat(n))
}

#[test]
fn invalid_unicode_is_replaced() {
    let req = v1(b"{\"series\":[{\"metric\":\"m\",\"host\":\"h\xff\",\"points\":[[1575317847,0.5]]}]}");
    assert_eq!(req.series[0].host, "h\u{FFFD}");
    assert_eq!(req.series[0].points, [P1(1575317847.0, 0.5)]);
    // Go replaces every byte of a cut sequence, and every lone surrogate.
    let s = b"{\"series\":[{\"metric\":\"a\xe2\x82b\",\"host\":\"\\ud800x\\udc00\"}]}";
    let req = v1(s);
    assert_eq!(req.series[0].metric, "a\u{FFFD}\u{FFFD}b");
    assert_eq!(req.series[0].host, "\u{FFFD}x\u{FFFD}");
    assert_eq!(v2(s).series[0].metric, "a\u{FFFD}\u{FFFD}b".as_bytes());
    assert_eq!(v1(r#"{"series":[{"host":"\ud83d\ude00\u0041\n\/"}]}"#).series[0].host, "\u{1F600}A\n/");
}

#[test]
fn ignored_fields_are_only_checked_for_syntax() {
    for x in ["1e400".to_owned(), nested(200), nested(9997), r#"{"a":[1,{"b":null}],"c":"\ud800"}"#.to_owned()] {
        let s = format!(r#"{{"series":[{{"metric":"m","x":{x}}}]}}"#);
        assert_eq!(v1(&s).series[0].metric, "m", "{:.80}", s);
        assert_eq!(v2(&s).series[0].metric, b"m", "{:.80}", s);
    }
    for x in ["01", "1.", "+1", "tru", "\"\u{1}\"", r#""\q""#, r#""\u12""#, "[1,]", "{\"a\"}", "{,}", &nested(10001)] {
        let s = format!(r#"{{"series":[{{"metric":"m","x":{x}}}]}}"#);
        assert!(V1::unmarshal(s.as_bytes()).is_err(), "{:.80}", s);
        assert!(V2::unmarshal_json(s.as_bytes()).is_err(), "{:.80}", s);
    }
    assert!(V1::unmarshal(br#"{"series":[]}x"#).is_err());
    assert!(V1::unmarshal(br#"{"series":[{"points":[[1e400,1]]}]}"#).is_err());
    assert!(V2::unmarshal_json(br#"{"series":[{"points":[{"timestamp":1.5}]}]}"#).is_err());
}

#[test]
fn duplicate_and_case_variant_keys() {
    assert_eq!(v1(r#"{"series":[{"metric":"m","metric":"n","Metric":"z"}]}"#).series[0].metric, "z");
    // A repeated array is decoded into the existing elements.
    let req = v1(r#"{"series":[{"points":[[1,2],[3,4]],"points":[[5]]}]}"#);
    assert_eq!(req.series[0].points, [P1(5.0, 0.0)]);
    let req = v1(r#"{"series":[{"metric":"a","host":"h"}],"Series":[{"metric":"b"},null]}"#);
    let got: Vec<_> = req.series.iter().map(|s| (s.metric.as_str(), s.host.as_str())).collect();
    assert_eq!(got, [("b", "h"), ("", "")]);
    // U+017F folds to `s`; `null` keeps the existing value.
    let req =
        v1(r#"{"series":[{"metric":"a","points":[[1,2,"x",{}]],"tags":["t",null]}],"ſeries":[{"tags":[null,null]}]}"#);
    assert_eq!(req.series[0].metric, "a");
    assert_eq!(req.series[0].points, [P1(1.0, 2.0)]);
    assert_eq!(req.series[0].tags, ["t", ""]);
    assert!(v1(r#"{"series":[{"metric":"a"}],"series":null}"#).series.is_empty());
    let s =
        r#"{"series":[{"source_type_name":"s","SourceTypeName":"t","source-type-name":"u","Source_Type_Name":"v"}]}"#;
    assert_eq!(v2(s).series[0].source_type_name, b"v");
    let req = v2(r#"{"series":[{"points":[{"timestamp":5,"value":1}],"Points":[{"value":2}],
        "resources":[{"name":"n","type":"t"}],"Resources":[{"name":"o"}]}]}"#);
    let s = &req.series[0];
    assert_eq!((s.points.len(), s.points[0].timestamp, s.points[0].value), (1, 5, 2.0));
    assert_eq!((&s.resources[0].name[..], &s.resources[0].r#type[..]), (&b"o"[..], &b"t"[..]));
}

#[test]
fn firehose_skips_other_fields() {
    let s = format!(r#"{{"x":1e400,"y":{},"records":[{{"data":"AmFi\r\n","z":"\ud800"}}]}}"#, nested(200));
    assert_eq!(firehose::process_request_body(s.as_bytes()).unwrap(), b"ab");
}
