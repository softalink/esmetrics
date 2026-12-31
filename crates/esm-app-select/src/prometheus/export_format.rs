//! `export.qtpl`
use esm_promql::storage::MetricName;
use esm_runtime::querytracer::Tracer;

use super::gotime::{self, Zone};
use super::json::{
    append_float, append_html_escaped, append_int, append_json_string, append_metric_name_object, append_query_trace,
    append_values_with_timestamps,
};

const RFC3339_MILLI: &str = "2006-01-02T15:04:05.999Z07:00";

/// The samples of a series to export.
#[derive(Clone, Copy)]
pub(super) struct ExportBlock<'a> {
    pub(super) mn: &'a MetricName,
    pub(super) timestamps: &'a [i64],
    pub(super) values: &'a [f64],
}

/// `ExportCSVHeader`
pub(super) fn append_csv_header(dst: &mut Vec<u8>, field_names: &[&str]) {
    if !field_names.is_empty() {
        dst.extend_from_slice(field_names.join(",").as_bytes());
        dst.push(b'\n');
    }
}

/// `ExportCSVLine`: a line per sample.
pub(super) fn append_csv_lines(dst: &mut Vec<u8>, xb: ExportBlock, field_names: &[&str], zone: Zone) {
    if field_names.is_empty() {
        return;
    }
    for (&timestamp, &value) in xb.timestamps.iter().zip(xb.values) {
        for (i, field_name) in field_names.iter().enumerate() {
            if i > 0 {
                dst.push(b',');
            }
            append_csv_field(dst, xb.mn, field_name, timestamp, value, zone);
        }
        dst.push(b'\n');
    }
}

fn needs_csv_quoting(s: &[u8]) -> bool {
    s.iter().any(|c| matches!(c, b'"' | b',' | b'\n'))
}

/// `exportCSVField`
fn append_csv_field(dst: &mut Vec<u8>, mn: &MetricName, field_name: &str, timestamp: i64, value: f64, zone: Zone) {
    match field_name {
        "__value__" => return append_float(dst, value),
        "__timestamp__" => return append_int(dst, timestamp),
        _ => {}
    }
    let Some(time_format) = field_name.strip_prefix("__timestamp__:") else {
        let v = mn.get_tag_value(field_name);
        if needs_csv_quoting(v) {
            append_json_string(dst, v);
        } else {
            dst.extend_from_slice(v);
        }
        return;
    };
    match time_format {
        "unix_s" => append_int(dst, timestamp / 1000),
        "unix_ms" => append_int(dst, timestamp),
        "unix_ns" => append_int(dst, timestamp.wrapping_mul(1_000_000)),
        "rfc3339" => gotime::append_format(dst, timestamp, RFC3339_MILLI, zone),
        _ => match time_format.strip_prefix("custom:") {
            Some(layout) => {
                let mut time = Vec::new();
                gotime::append_format(&mut time, timestamp, layout, zone);
                if needs_csv_quoting(&time) {
                    // The template escapes the quoted value for HTML too.
                    let mut quoted = Vec::new();
                    append_json_string(&mut quoted, &time);
                    append_html_escaped(dst, &quoted);
                } else {
                    dst.extend_from_slice(&time);
                }
            }
            None => {
                dst.extend_from_slice(b"Unsupported timeFormat=");
                dst.extend_from_slice(time_format.as_bytes());
            }
        },
    }
}

/// `ExportPrometheusLine`: a line per sample.
pub(super) fn append_prometheus_lines(dst: &mut Vec<u8>, xb: ExportBlock) {
    if xb.timestamps.is_empty() {
        return;
    }
    let mut name = Vec::new();
    append_prometheus_metric_name(&mut name, xb.mn);
    for (&timestamp, &value) in xb.timestamps.iter().zip(xb.values) {
        dst.extend_from_slice(&name);
        dst.push(b' ');
        append_float(dst, value);
        dst.push(b' ');
        append_int(dst, timestamp);
        dst.push(b'\n');
    }
}

/// `ExportJSONLine`
pub(super) fn append_json_line(dst: &mut Vec<u8>, xb: ExportBlock) {
    if xb.timestamps.is_empty() {
        return;
    }
    dst.extend_from_slice(br#"{"metric":"#);
    append_metric_name_object(dst, xb.mn);
    dst.extend_from_slice(br#","values":["#);
    for (i, &v) in xb.values.iter().enumerate() {
        if i > 0 {
            dst.push(b',');
        }
        append_special_json_value(dst, v);
    }
    dst.extend_from_slice(br#"],"timestamps":["#);
    for (i, &timestamp) in xb.timestamps.iter().enumerate() {
        if i > 0 {
            dst.push(b',');
        }
        append_int(dst, timestamp);
    }
    dst.extend_from_slice(b"]}\n");
}

/// `convertValueToSpecialJSON`
fn append_special_json_value(dst: &mut Vec<u8>, v: f64) {
    if v.is_nan() {
        dst.extend_from_slice(b"null");
    } else if v.is_infinite() {
        dst.extend_from_slice(if v > 0.0 { br#""Infinity""# } else { br#""-Infinity""# });
    } else {
        append_float(dst, v);
    }
}

/// `ExportPromAPIHeader`
pub(super) const PROM_API_HEADER: &str = r#"{"status":"success","data":{"resultType":"matrix","result":["#;

/// `ExportPromAPILine`
pub(super) fn append_prom_api_line(dst: &mut Vec<u8>, xb: ExportBlock) {
    dst.extend_from_slice(br#"{"metric":"#);
    append_metric_name_object(dst, xb.mn);
    dst.extend_from_slice(br#","values":"#);
    append_values_with_timestamps(dst, xb.values, xb.timestamps);
    dst.push(b'}');
}

/// `ExportPromAPIFooter`
pub(super) fn append_prom_api_footer(dst: &mut Vec<u8>, qt: &Tracer) {
    dst.extend_from_slice(b"]}");
    qt.donef(format_args!("export format=promapi"));
    append_query_trace(dst, qt);
    dst.push(b'}');
}

/// Appends the tags as `name="value"` separated with commas. `append_name` appends a tag name.
pub(super) fn append_prometheus_tags(dst: &mut Vec<u8>, mn: &MetricName, append_name: impl Fn(&mut Vec<u8>, &[u8])) {
    for (i, tag) in mn.tags.iter().enumerate() {
        if i > 0 {
            dst.push(b',');
        }
        append_name(dst, &tag.key);
        dst.push(b'=');
        append_escaped_label(dst, &tag.value);
    }
}

/// `prometheusMetricName`
pub(super) fn append_prometheus_metric_name(dst: &mut Vec<u8>, mn: &MetricName) {
    dst.extend_from_slice(&mn.metric_group);
    if !mn.tags.is_empty() {
        dst.push(b'{');
        append_prometheus_tags(dst, mn, |dst, name| dst.extend_from_slice(name));
        dst.push(b'}');
    }
}

/// `escapePrometheusLabel`
pub(super) fn append_escaped_label(dst: &mut Vec<u8>, s: &[u8]) {
    dst.push(b'"');
    for &c in s {
        match c {
            b'\\' => dst.extend_from_slice(br"\\"),
            b'\n' => dst.extend_from_slice(br"\n"),
            b'"' => dst.extend_from_slice(br#"\""#),
            c => dst.push(c),
        }
    }
    dst.push(b'"');
}

#[cfg(test)]
#[path = "export_format_tests.rs"]
mod tests;
