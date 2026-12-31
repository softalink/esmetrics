//! `util.qtpl` and the value formatting of `quicktemplate`, which the responses are generated with.
use std::io::Write;

use esm_promql::storage::MetricName;
use esm_runtime::querytracer::Tracer;

/// Appends the decimal form of `n`.
pub(super) fn append_uint(dst: &mut Vec<u8>, mut n: u64) {
    let mut buf = [0; 20];
    let mut start = buf.len();
    loop {
        start -= 1;
        buf[start] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    dst.extend_from_slice(&buf[start..]);
}

/// Appends the decimal form of `n`.
pub(super) fn append_int(dst: &mut Vec<u8>, n: i64) {
    if n < 0 {
        dst.push(b'-');
    }
    append_uint(dst, n.unsigned_abs());
}

/// Appends `n / 1000` with up to 3 decimal digits.
fn append_thousandths(dst: &mut Vec<u8>, n: i64) {
    if n < 0 {
        dst.push(b'-');
    }
    let n = n.unsigned_abs();
    append_uint(dst, n / 1000);
    let frac = n % 1000;
    if frac == 0 {
        return;
    }
    let digits = [b'0' + (frac / 100) as u8, b'0' + (frac / 10 % 10) as u8, b'0' + (frac % 10) as u8];
    let len = digits.iter().rposition(|&d| d != b'0').map_or(0, |i| i + 1);
    dst.push(b'.');
    dst.extend_from_slice(&digits[..len]);
}

/// Different decimals with up to 15 significant digits are different as floats too.
const MAX_EXACT_DECIMAL: f64 = 1e15;

/// `{%f v %}`: the shortest decimal form without an exponent.
pub(super) fn append_float(dst: &mut Vec<u8>, v: f64) {
    if v.is_nan() {
        return dst.extend_from_slice(b"NaN");
    }
    if v.is_infinite() {
        return dst.extend_from_slice(if v > 0.0 { b"+Inf" } else { b"-Inf" });
    }
    let n = v as i64;
    // Negative zero is formatted as 0.
    if n != i64::MAX && n as f64 == v {
        return append_int(dst, n);
    }
    let thousandths = (v * 1e3).round();
    if thousandths.abs() < MAX_EXACT_DECIMAL && thousandths / 1e3 == v {
        // The decimal is the only one with up to 15 digits which gives `v`, so it is the shortest.
        return append_thousandths(dst, thousandths as i64);
    }
    // Writing to a Vec cannot fail.
    let _ = write!(dst, "{v}");
}

/// Appends the `timestamp` in milliseconds as seconds: `{%f= float64(timestamp)/1e3 %}`.
fn append_timestamp(dst: &mut Vec<u8>, timestamp: i64) {
    if timestamp.unsigned_abs() < MAX_EXACT_DECIMAL as u64 {
        append_thousandths(dst, timestamp);
    } else {
        append_float(dst, timestamp as f64 / 1e3);
    }
}

/// `{%qz= s %}`: a JSON string. Invalid UTF-8 is passed as is, like in Go.
pub(crate) fn append_json_string(dst: &mut Vec<u8>, s: &[u8]) {
    dst.push(b'"');
    let mut rest = s;
    while let Some(i) = rest.iter().position(|&c| c < 0x20 || matches!(c, b'"' | b'\\' | b'<' | b'\'')) {
        dst.extend_from_slice(&rest[..i]);
        match rest[i] {
            b'\n' => dst.extend_from_slice(br"\n"),
            b'\r' => dst.extend_from_slice(br"\r"),
            b'\t' => dst.extend_from_slice(br"\t"),
            0x08 => dst.extend_from_slice(br"\b"),
            0x0c => dst.extend_from_slice(br"\f"),
            b'"' => dst.extend_from_slice(br#"\""#),
            b'\\' => dst.extend_from_slice(br"\\"),
            c => {
                let _ = write!(dst, "\\u{c:04x}");
            }
        }
        rest = &rest[i + 1..];
    }
    dst.extend_from_slice(rest);
    dst.push(b'"');
}

/// Appends `s` with the characters special for HTML escaped.
pub(super) fn append_html_escaped(dst: &mut Vec<u8>, s: &[u8]) {
    for &c in s {
        match c {
            b'<' => dst.extend_from_slice(b"&lt;"),
            b'>' => dst.extend_from_slice(b"&gt;"),
            b'"' => dst.extend_from_slice(b"&quot;"),
            b'\'' => dst.extend_from_slice(b"&#39;"),
            b'&' => dst.extend_from_slice(b"&amp;"),
            c => dst.push(c),
        }
    }
}

/// `metricNameObject`
pub(super) fn append_metric_name_object(dst: &mut Vec<u8>, mn: &MetricName) {
    dst.push(b'{');
    if !mn.metric_group.is_empty() {
        dst.extend_from_slice(br#""__name__":"#);
        append_json_string(dst, &mn.metric_group);
        if !mn.tags.is_empty() {
            dst.push(b',');
        }
    }
    for (i, tag) in mn.tags.iter().enumerate() {
        if i > 0 {
            dst.push(b',');
        }
        append_json_string(dst, &tag.key);
        dst.push(b':');
        append_json_string(dst, &tag.value);
    }
    dst.push(b'}');
}

/// `metricRow`
pub(super) fn append_metric_row(dst: &mut Vec<u8>, timestamp: i64, value: f64) {
    dst.push(b'[');
    append_timestamp(dst, timestamp);
    dst.extend_from_slice(b",\"");
    append_float(dst, value);
    dst.extend_from_slice(b"\"]");
}

/// `valuesWithTimestamps`
pub(super) fn append_values_with_timestamps(dst: &mut Vec<u8>, values: &[f64], timestamps: &[i64]) {
    dst.push(b'[');
    for (i, (&v, &ts)) in values.iter().zip(timestamps).enumerate() {
        if i > 0 {
            dst.push(b',');
        }
        append_metric_row(dst, ts, v);
    }
    dst.push(b']');
}

/// `dumpQueryTrace`
pub(crate) fn append_query_trace(dst: &mut Vec<u8>, qt: &Tracer) {
    let trace = qt.to_json();
    if !trace.is_empty() {
        dst.extend_from_slice(br#","trace":"#);
        dst.extend_from_slice(trace.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(f: impl FnOnce(&mut Vec<u8>)) -> String {
        let mut dst = Vec::new();
        f(&mut dst);
        String::from_utf8(dst).unwrap()
    }

    /// The expected values are produced by `quicktemplate`.
    #[test]
    fn formats_floats_like_quicktemplate() {
        for (v, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.5, "1.5"),
            (-1.05, "-1.05"),
            (0.001, "0.001"),
            (-0.25, "-0.25"),
            (0.1 + 0.2, "0.30000000000000004"),
            (49.72222222222222, "49.72222222222222"),
            (1e-7, "0.0000001"),
            (1e21, "1000000000000000000000"),
            (9223372036854775808.0, "9223372036854776000"),
            (-9223372036854775808.0, "-9223372036854775808"),
            (123456789012.345, "123456789012.345"),
            (1234567890123456.8, "1234567890123456.8"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "+Inf"),
            (f64::NEG_INFINITY, "-Inf"),
        ] {
            assert_eq!(text(|dst| append_float(dst, v)), expected);
        }
    }

    #[test]
    fn short_floats_match_the_generic_formatting() {
        let mut x = 1u64;
        for i in 0..200_000u64 {
            // A linear congruential generator.
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let v = (x >> (i % 50)) as i64 as f64 / 1e3;
            assert_eq!(text(|dst| append_float(dst, v)), format!("{v}"));
            let ts = (x >> 14) as i64;
            assert_eq!(text(|dst| append_timestamp(dst, ts)), text(|dst| append_float(dst, ts as f64 / 1e3)));
        }
        assert_eq!(text(|dst| append_timestamp(dst, -1500)), "-1.5");
        assert_eq!(text(|dst| append_int(dst, i64::MIN)), i64::MIN.to_string());
    }

    #[test]
    fn escapes_strings() {
        assert_eq!(text(|dst| append_json_string(dst, b"a\n\"\\<'>\x01&\x08")), r#""a\n\"\\\u003c\u0027>\u0001&\b""#);
        assert_eq!(
            text(|dst| append_html_escaped(dst, b"<a href='x'>\"&\"")),
            "&lt;a href=&#39;x&#39;&gt;&quot;&amp;&quot;"
        );
        let mut dst = Vec::new();
        append_json_string(&mut dst, b"\xff");
        assert_eq!(dst, b"\"\xff\"");
    }

    #[test]
    fn formats_metrics() {
        let mut mn = MetricName::default();
        assert_eq!(text(|dst| append_metric_name_object(dst, &mn)), "{}");
        mn.add_tag("a", "b");
        assert_eq!(text(|dst| append_metric_name_object(dst, &mn)), r#"{"a":"b"}"#);
        mn.add_tag("__name__", "foo");
        mn.add_tag("c", "d");
        assert_eq!(text(|dst| append_metric_name_object(dst, &mn)), r#"{"__name__":"foo","a":"b","c":"d"}"#);
        assert_eq!(text(|dst| append_values_with_timestamps(dst, &[], &[])), "[]");
        let got = text(|dst| append_values_with_timestamps(dst, &[1.0, 2.5], &[1000, 1010]));
        assert_eq!(got, r#"[[1,"1"],[1.01,"2.5"]]"#);
    }
}
