use std::time::Duration;

use super::*;
use crate::flagutil::parse_args;

crate::flag!(FOO_FLAG_STRING: ArrayString, "fooFlagString", ArrayString::default(), "test");
crate::flag!(FOO_FLAG_DURATION: ArrayDuration, "fooFlagDuration", ArrayDuration::default(), "test");
crate::flag!(FOO_FLAG_BOOL: ArrayBool, "fooFlagBool", ArrayBool::default(), "test");
crate::flag!(FOO_FLAG_INT: ArrayInt, "fooFlagInt", ArrayInt::default(), "test");
crate::flag!(FOO_FLAG_BYTES: ArrayBytes, "fooFlagBytes", ArrayBytes::default(), "test");

/// The `init` and `TestMain` of array_test.go.
fn parse_test_flags() {
    static PARSE: std::sync::Once = std::sync::Once::new();
    PARSE.call_once(|| {
        let args = [
            "-fooFlagString=foo",
            "-fooFlagString=bar",
            "-fooFlagDuration=10s",
            "-fooFlagDuration=5m",
            "-fooFlagBool=true",
            "-fooFlagBool=false,true",
            "-fooFlagBool",
            "-fooFlagInt=1",
            "-fooFlagInt=2,3",
            "-fooFlagBytes=10MB",
            "-fooFlagBytes=23,10kib",
        ];
        parse_args(args.map(String::from)).unwrap();
    });
}

#[test]
fn array_string() {
    parse_test_flags();
    assert_eq!(FOO_FLAG_STRING.get().0, ["foo", "bar"]);
}

#[test]
fn array_duration() {
    parse_test_flags();
    assert_eq!(FOO_FLAG_DURATION.get().a, [Duration::from_secs(10), Duration::from_secs(300)]);
}

#[test]
fn array_bool() {
    parse_test_flags();
    assert_eq!(FOO_FLAG_BOOL.get().0, [true, false, true, true]);
}

#[test]
fn array_int() {
    parse_test_flags();
    assert_eq!(FOO_FLAG_INT.get().a, [1, 2, 3]);
}

#[test]
fn array_bytes() {
    parse_test_flags();
    let result: Vec<i64> = FOO_FLAG_BYTES.get().a.iter().map(|b| b.n).collect();
    assert_eq!(result, [10_000_000, 23, 10240]);
}

#[test]
fn array_string_set() {
    for (s, want) in [
        ("", ""),
        (r"foo", r"foo"),
        (r#"fo"o"#, r#""fo\"o""#),
        (r"fo'o", r#""fo'o""#),
        (r"fo{o", r#""fo{o""#),
        (r"fo[o", r#""fo[o""#),
        (r"fo(o", r#""fo(o""#),
        (r#"foo{bar="baz",x="y"}"#, r#""foo{bar=\"baz\",x=\"y\"}""#),
        (r#"foo{bar="ba}z",x="y"}"#, r#""foo{bar=\"ba}z\",x=\"y\"}""#),
        (r#"foo{bar='baz',x="y"}"#, r#""foo{bar='baz',x=\"y\"}""#),
        (r"foo{bar='baz',x='y'}", r#""foo{bar='baz',x='y'}""#),
        (r"foo{bar='ba}z',x='y'}", r#""foo{bar='ba}z',x='y'}""#),
        (r#"{foo="ba[r",baz='a'}"#, r#""{foo=\"ba[r\",baz='a'}""#),
        (r"[1,2,3]", r#""[1,2,3]""#),
        (r#"{"foo":"ba,r",baz:x}"#, r#""{\"foo\":\"ba,r\",baz:x}""#),
        (r#""foo""#, r"foo"),
        (r#""fo,'o""#, r#""fo,'o""#),
        (r#""f\\o,\'\"o""#, r#""f\\o,\\'\"o""#),
        (r#""foo{bar='baz',x='y'}""#, r#""foo{bar='baz',x='y'}""#),
        (r"'foo'", r"foo"),
        (r#"'fo,"o'"#, r#""fo,\"o""#),
        (r#"'f\\o,\'\"o'"#, r#""f\\o,'\\\"o""#),
        (r#"'foo{bar="baz",x="y"}'"#, r#""foo{bar=\"baz\",x=\"y\"}""#),
        (r"foo,bar,baz", r"foo,bar,baz"),
        (r#""foo",'bar',{[(ba'",z""#, r#"foo,bar,"{[(ba'\",z\"""#),
        (r#"foo,b"'ar,"baz,d"#, r#"foo,"b\"'ar,\"baz",d"#),
        (r#"{foo="b,ar"},baz{x="y",z="d"}"#, r#""{foo=\"b,ar\"}","baz{x=\"y\",z=\"d\"}""#),
        (r#""""#, r""),
        (r"''", r""),
        (r",", r","),
        (r#",foo,,ba"r,"#, r#",foo,,"ba\"r","#),
        (r#""foo,b\nar""#, r#""foo,b\nar""#),
        (r#""foo\x23bar""#, "foo\x23bar"),
    ] {
        assert_eq!(ArrayString::parse(s).unwrap().to_flag_string(), want, "{s:?}");
    }
}

#[test]
fn array_string_get_optional_arg() {
    for (s, idx, want) in [
        ("", 0, ""),
        ("", 1, ""),
        ("foo", 0, "foo"),
        ("foo", 23, "foo"),
        ("foo,bar", 0, "foo"),
        ("foo,bar", 1, "bar"),
        ("foo,bar", 2, ""),
    ] {
        assert_eq!(ArrayString::parse(s).unwrap().get_optional_arg(idx), want, "{s:?} {idx}");
    }
}

#[test]
fn array_string_string() {
    for s in [
        "",
        "foo",
        "foo,bar",
        ",",
        ",foo,",
        r#"", foo","b\"ar","#,
        r#","\nfoo\\",bar"#,
        r#""foo{bar=~\"baz\",a!=\"b\"}","{a='b,{[(c'}""#,
    ] {
        assert_eq!(ArrayString::parse(s).unwrap().to_flag_string(), s);
    }
}

#[test]
fn array_duration_set() {
    for (s, want) in [("", "42s"), (r"1m", r"1m0s"), (r"5m,1s,1h", r"5m0s,1s,1h0m0s"), (r"5m,,1h", r"5m0s,42s,1h0m0s")]
    {
        let mut a = ArrayDuration::new(Duration::from_secs(42));
        a.set(s).unwrap();
        assert_eq!(a.to_flag_string(), want, "{s:?}");
    }
}

#[test]
fn array_duration_get_optional_arg() {
    for (s, idx, default_value, want) in [
        ("", 0, Duration::from_secs(1), Duration::from_secs(1)),
        ("", 1, Duration::from_secs(60), Duration::from_secs(60)),
        ("10s,1m", 1, Duration::from_secs(60), Duration::from_secs(60)),
        ("10s", 3, Duration::from_secs(60), Duration::from_secs(10)),
    ] {
        let mut a = ArrayDuration::new(default_value);
        a.set(s).unwrap();
        assert_eq!(a.get_optional_arg(idx), want, "{s:?} {idx}");
    }
}

#[test]
fn array_duration_string() {
    for s in ["10s,1m0s", "5m0s,1s"] {
        assert_eq!(ArrayDuration::parse(s).unwrap().to_flag_string(), s);
    }
}

#[test]
fn array_bool_set() {
    for (s, want) in [
        ("", "false"),
        (r"true", r"true"),
        (r"false,True,False", r"false,true,false"),
        (r"1,,False", r"true,false,false"),
    ] {
        assert_eq!(ArrayBool::parse(s).unwrap().to_flag_string(), want, "{s:?}");
    }
}

#[test]
fn array_bool_get_optional_arg() {
    for (s, idx, want) in [("", 0, false), ("", 1, false), ("true,true,false", 1, true), ("true", 2, true)] {
        assert_eq!(ArrayBool::parse(s).unwrap().get_optional_arg(idx), want, "{s:?} {idx}");
    }
}

#[test]
fn array_bool_string() {
    for s in ["true", "true,false", "false,true"] {
        assert_eq!(ArrayBool::parse(s).unwrap().to_flag_string(), s);
    }
}

#[test]
fn array_int_set() {
    for (s, want, values) in [
        ("", "42", &[42][..]),
        (r"1", r"1", &[1][..]),
        (r"-2,3,-64", r"-2,3,-64", &[-2, 3, -64][..]),
        (r",,-64,", r"42,42,-64,42", &[42, 42, -64, 42][..]),
    ] {
        let mut a = ArrayInt::new(42);
        a.set(s).unwrap();
        assert_eq!(a.to_flag_string(), want, "{s:?}");
        assert_eq!(a.values(), values);
    }
}

#[test]
fn array_int_get_optional_arg() {
    for (s, idx, default_value, want) in [("", 0, 123, 123), ("", 1, -34, -34), ("10,1", 1, 234, 1), ("10", 3, -34, 10)]
    {
        let mut a = ArrayInt::new(default_value);
        a.set(s).unwrap();
        assert_eq!(a.get_optional_arg(idx), want, "{s:?} {idx}");
    }
}

#[test]
fn array_int_string() {
    for s in ["10,1", "-5,1,123"] {
        assert_eq!(ArrayInt::parse(s).unwrap().to_flag_string(), s);
    }
}

#[test]
fn array_bytes_set() {
    for (s, want) in [("", "42"), (r"1", r"1"), (r"-2,3,10kb", r"-2,3,10KB"), (r",,10kb", r"42,42,10KB")] {
        let mut a = ArrayBytes::new(42);
        a.set(s).unwrap();
        assert_eq!(a.to_flag_string(), want, "{s:?}");
    }
}

#[test]
fn array_bytes_get_optional_arg() {
    for (s, idx, default_value, want) in
        [("", 0, 123, 123), ("", 1, -34, -34), ("10,1", 1, 234, 1), ("10,1", 3, 234, 234), ("10Kb", 3, -34, 10000)]
    {
        let mut a = ArrayBytes::new(default_value);
        a.set(s).unwrap();
        assert_eq!(a.get_optional_arg(idx), want, "{s:?} {idx}");
    }
}

#[test]
fn array_bytes_string() {
    for s in ["10.5KiB,1", "-5,1,123MB"] {
        assert_eq!(ArrayBytes::parse(s).unwrap().to_flag_string(), s);
    }
}

// flag_test.go.
crate::flag!(FOO_INT_DYNAMIC: i64, "fooFlagIntDynamicDefault", 42, "test", hint = "2 * availableCPUs");
crate::flag!(FOO_ARRAY_INT_DYNAMIC: ArrayInt, "fooFlagArrayIntDynamicDefault", ArrayInt::new(42), "test",
    hint = "2 * availableCPUs");
crate::flag!(FOO_ARRAY_INT_PLAIN: ArrayInt, "fooFlagArrayIntPlainDefault", ArrayInt::new(42), "test");

#[test]
fn new_int_with_dynamic_default_success() {
    use crate::flagutil::AnyFlag;
    // -help must show the value together with the hint.
    assert_eq!(FOO_INT_DYNAMIC.default_note(), " (default 42 = 2 * availableCPUs)");
    // The flag value must stay the calculated one.
    assert_eq!(*FOO_INT_DYNAMIC.get(), 42);
}

#[test]
fn new_array_int_with_dynamic_default_success() {
    use crate::flagutil::AnyFlag;
    // Array flags keep the default in the description, so the hint must go there.
    let usage = FOO_ARRAY_INT_DYNAMIC.usage();
    assert!(usage.contains("(default 42 = 2 * availableCPUs)"), "{usage:?}");
    assert_eq!(FOO_ARRAY_INT_DYNAMIC.get().get_optional_arg(0), 42);
}

#[test]
fn new_array_int_keeps_plain_default() {
    use crate::flagutil::AnyFlag;
    let usage = FOO_ARRAY_INT_PLAIN.usage();
    assert!(usage.contains("(default 42)"), "{usage:?}");
    assert_eq!(FOO_ARRAY_INT_PLAIN.get().get_optional_arg(0), 42);
}
