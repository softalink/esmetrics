//! The custom dashboards of `-vmui.customDashboardsPath`, reencoded like Go's `encoding/json`
//! does with the structs of `vmui.go`.
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use esm_runtime::gofmt::Quoted;
use serde_json::Value;

/// A JSON string as written by Go, with the characters special in HTML escaped.
pub(super) fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' || matches!(c, '<' | '>' | '&' | '\u{2028}' | '\u{2029}') => {
                // Writing to a String cannot fail.
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The value of the field, matching its name without regard to the case as Go does.
/// A `null` counts as a missing field.
fn field<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    let fields = object.as_object()?;
    let value = fields.get(name).or_else(|| fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v));
    value.filter(|v| !v.is_null())
}

fn mismatch(value: &Value, what: &str) -> anyhow::Error {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    anyhow!("json: cannot unmarshal {kind} into Go value of type {what}")
}

fn string_field(object: &Value, name: &str) -> Result<String> {
    match field(object, name) {
        None => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Err(mismatch(v, "string")),
    }
}

/// `None` is Go's nil slice.
fn array_field<'a>(object: &'a Value, name: &str) -> Result<Option<&'a [Value]>> {
    match field(object, name) {
        None => Ok(None),
        Some(Value::Array(a)) => Ok(Some(a)),
        Some(v) => Err(mismatch(v, "slice")),
    }
}

fn string_array(object: &Value, name: &str) -> Result<Option<Vec<String>>> {
    let Some(items) = array_field(object, name)? else { return Ok(None) };
    let strings = items.iter().map(|v| match v {
        Value::Null => Ok(json_string("")),
        Value::String(s) => Ok(json_string(s)),
        v => Err(mismatch(v, "string")),
    });
    strings.collect::<Result<_>>().map(Some)
}

/// Appends `"name":value` unless the value is empty (`omitempty`).
fn push_string(out: &mut Vec<String>, name: &str, value: &str) {
    if !value.is_empty() {
        out.push(format!("\"{name}\":{}", json_string(value)));
    }
}

fn array(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}

fn object(fields: &[String]) -> String {
    format!("{{{}}}", fields.join(","))
}

fn check_object(value: &Value, what: &str) -> Result<()> {
    match value {
        Value::Object(_) | Value::Null => Ok(()),
        v => Err(mismatch(v, what)),
    }
}

fn panel(panel: &Value) -> Result<String> {
    check_object(panel, "vmselect.panelSettings")?;
    let mut out = Vec::new();
    for name in ["title", "description", "unit"] {
        push_string(&mut out, name, &string_field(panel, name)?);
    }
    let expr = string_array(panel, "expr")?;
    out.push(format!("\"expr\":{}", expr.map_or_else(|| "null".to_owned(), |e| array(&e))));
    if let Some(alias) = string_array(panel, "alias")?
        && !alias.is_empty()
    {
        out.push(format!("\"alias\":{}", array(&alias)));
    }
    let show_legend = match field(panel, "showLegend") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(v) => return Err(mismatch(v, "bool")),
    };
    out.push(format!("\"showLegend\":{show_legend}"));
    match field(panel, "width") {
        None => {}
        Some(v) => {
            let width = v.as_i64().ok_or_else(|| mismatch(v, "int"))?;
            if width != 0 {
                out.push(format!("\"width\":{width}"));
            }
        }
    }
    Ok(object(&out))
}

fn row(row: &Value) -> Result<String> {
    check_object(row, "vmselect.dashboardRow")?;
    let mut out = Vec::new();
    push_string(&mut out, "title", &string_field(row, "title")?);
    let panels = match array_field(row, "panels")? {
        None => "null".to_owned(),
        Some(panels) => array(&panels.iter().map(panel).collect::<Result<Vec<_>>>()?),
    };
    out.push(format!("\"panels\":{panels}"));
    Ok(object(&out))
}

/// Returns the reencoded dashboard, or `None` if it has no rows.
fn dashboard(data: &[u8]) -> Result<Option<String>> {
    let value: Value = serde_json::from_slice(data)?;
    check_object(&value, "vmselect.dashboardSettings")?;
    let mut out = Vec::new();
    for name in ["title", "filename"] {
        push_string(&mut out, name, &string_field(&value, name)?);
    }
    let rows = array_field(&value, "rows")?.unwrap_or_default();
    if rows.is_empty() {
        return Ok(None);
    }
    let rows = rows.iter().map(row).collect::<Result<Vec<_>>>()?;
    out.push(format!("\"rows\":{}", array(&rows)));
    Ok(Some(object(&out)))
}

/// The settings of all the `*.json` dashboards in the directory.
pub(super) fn collect(path: &str) -> Result<String> {
    if !Path::new(path).exists() {
        bail!("cannot find folder {}", Quoted(path));
    }
    let entries = std::fs::read_dir(path).with_context(|| format!("cannot read directory {}", Quoted(path)))?;
    let mut files = Vec::new();
    for entry in entries {
        files.push(entry?.path());
    }
    files.sort();
    let mut dashboards = Vec::new();
    for file in files.iter().filter(|f| f.as_os_str().as_encoded_bytes().ends_with(b".json")) {
        let data = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
        let settings = dashboard(&data).with_context(|| format!("cannot parse file {}", file.display()))?;
        dashboards.extend(settings);
    }
    let dashboards = if dashboards.is_empty() { "null".to_owned() } else { array(&dashboards) };
    Ok(format!("{{\"dashboardsSettings\":{dashboards}}}"))
}
