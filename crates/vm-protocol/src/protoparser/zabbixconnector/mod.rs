//! `lib/protoparser/zabbixconnector`: the history export of Zabbix connectors.
pub mod stream;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use vm_runtime::metrics::{Counter, get_or_create_counter};
use vm_runtime::{errorf, flag};

use super::rows::lines;
use crate::fastjson::Value;
use crate::quote_bytes as q;

flag!(ADD_GROUPS_VALUE: String, "zabbixconnector.addGroupsValue", String::new(),
    "If set to non-empty value, enables adding Zabbix host groups to labels and set value for these labels.");
flag!(ADD_EMPTY_TAGS_VALUE: String, "zabbixconnector.addEmptyTagsValue", String::new(),
    "If set to non-empty value, enables adding Zabbix tags without values to labels and set value for these labels.");
flag!(ADD_DUPLICATE_TAGS_SEPARATOR: String, "zabbixconnector.addDuplicateTagsSeparator", String::new(),
    "If set to non-empty value, enables merging of duplicate Zabbix tag values and set a separator for the values of these labels.");

/// The values of the `zabbixconnector.*` flags.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub add_groups_value: String,
    pub add_empty_tags_value: String,
    pub add_duplicate_tags_separator: String,
}

impl Options {
    pub fn from_flags() -> Self {
        Self {
            add_groups_value: ADD_GROUPS_VALUE.get().clone(),
            add_empty_tags_value: ADD_EMPTY_TAGS_VALUE.get().clone(),
            add_duplicate_tags_separator: ADD_DUPLICATE_TAGS_SEPARATOR.get().clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, PartialOrd)]
pub struct Tag {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub tags: Vec<Tag>,
    pub value: f64,
    /// Milliseconds.
    pub timestamp: i64,
}

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"zabbixconnector\"}"));
inventory::submit! { vm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

/// Parses JSON lines. Invalid lines are logged and skipped.
pub fn unmarshal_rows(s: &[u8], options: &Options) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in lines(s).filter(|l| !l.is_empty()) {
        let skip = |e: anyhow::Error| {
            errorf!("skipping json line {} because of error: {:#}", q(line), e);
            INVALID_LINES.inc();
        };
        let v = match Value::parse(line) {
            Ok(v) => v,
            Err(e) => {
                skip(e);
                continue;
            }
        };
        match int64(&v, "type") {
            Ok(0 | 3) => {}
            Ok(_) => {
                // Only numeric item values are imported.
                INVALID_LINES.inc();
                continue;
            }
            Err(e) => {
                skip(e.context("missing `type` element"));
                continue;
            }
        }
        match unmarshal_row(&v, options) {
            Ok(row) => rows.push(row),
            Err(e) => skip(e),
        }
    }
    rows
}

fn member<'v, 'a>(v: &'v Value<'a>, key: &str) -> Result<&'v Value<'a>> {
    v.get(key).context("value is not exist")
}

fn int64(v: &Value, key: &str) -> Result<i64> {
    let v = member(v, key)?;
    match v {
        Value::Number(_) => v.int64(),
        _ => bail!("value doesn't contain int64; it contains {}", v.type_name()),
    }
}

fn float64(v: &Value, key: &str) -> Result<f64> {
    let v = member(v, key)?;
    match v {
        Value::Number(_) => v.float64(),
        _ => bail!("value doesn't contain float64; it contains {}", v.type_name()),
    }
}

fn array<'v, 'a>(v: &'v Value<'a>, key: &str) -> Result<&'v [Value<'a>]> {
    let v = member(v, key)?;
    match v {
        Value::Array(a) => Ok(a),
        _ => bail!("value doesn't contain array; it contains {}", v.type_name()),
    }
}

fn unmarshal_row(o: &Value, options: &Options) -> Result<Row> {
    let Some(host @ Value::Object(_)) = o.get("host") else {
        bail!("missing `host` object");
    };
    let mut row = Row::default();
    let mut add = |key: &str, value: &[u8]| row.tags.push(Tag { key: key.into(), value: value.to_vec() });
    let id = host.get_string_bytes("host");
    if id.is_empty() {
        bail!("missing `host` element in `host` object");
    }
    add("host", id);
    let name = host.get_string_bytes("name");
    if name.is_empty() {
        bail!("missing `name` element in `host` object");
    }
    add("hostname", name);
    let name = o.get_string_bytes("name");
    if name.is_empty() {
        bail!("missing `name` element");
    }
    add("__name__", name);
    row.value = float64(o, "value").context("missing `value` element")?;
    let clock = int64(o, "clock").context("missing `clock` element")?;
    let ns = int64(o, "ns").context("missing `ns` element")?;
    row.timestamp = clock.wrapping_mul(1000).wrapping_add(ns / 1_000_000);

    if !options.add_groups_value.is_empty() {
        for g in array(o, "groups").context("missing `groups` element")? {
            let k = g.string_bytes().unwrap_or_default();
            if !k.is_empty() {
                let key = [b"group_", k].concat();
                row.tags.push(Tag { key, value: options.add_groups_value.clone().into_bytes() });
            }
        }
    }

    let empty_value = options.add_empty_tags_value.as_bytes();
    let separator = options.add_duplicate_tags_separator.as_bytes();
    let mut index_by_name = HashMap::new();
    for t in array(o, "item_tags").context("missing `item_tags` element")? {
        let k = t.get_string_bytes("tag");
        let mut v = t.get_string_bytes("value");
        if k.is_empty() || (v.is_empty() && empty_value.is_empty()) {
            continue;
        }
        if v.is_empty() {
            v = empty_value;
        }
        let key = [b"tag_", k].concat();
        if separator.is_empty() {
            row.tags.push(Tag { key, value: v.to_vec() });
            continue;
        }
        // Merge the values of duplicate tags.
        let i = *index_by_name.entry(k).or_insert_with(|| {
            row.tags.push(Tag { key, value: Vec::new() });
            row.tags.len() - 1
        });
        let value = &mut row.tags[i].value;
        if !value.is_empty() {
            value.extend_from_slice(separator);
        }
        value.extend_from_slice(v);
    }
    Ok(row)
}

#[cfg(test)]
mod tests;
