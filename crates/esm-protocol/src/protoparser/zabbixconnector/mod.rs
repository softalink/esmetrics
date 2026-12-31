//! `lib/protoparser/zabbixconnector`: the history export of Zabbix connectors.
pub mod stream;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{errorf, flag};

use super::rows::lines;
use crate::arena::{Arena, recycle_vec};
use crate::fastjson::{Cache, Value};
use crate::protoparser::protoparserutil::Recycle;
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
pub struct Tag<'a> {
    pub key: Cow<'a, [u8]>,
    pub value: Cow<'a, [u8]>,
}

/// A sample, borrowed from [`Rows`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<'r, 'a> {
    pub tags: &'r [Tag<'a>],
    pub value: f64,
    /// Milliseconds.
    pub timestamp: i64,
}

#[derive(Debug)]
struct RowRec {
    tags_end: u32,
    value: f64,
    timestamp: i64,
}

/// The rows of one block of lines. Reuse it with [`Rows::recycle`].
#[derive(Default)]
pub struct Rows<'a> {
    rows: Vec<RowRec>,
    tags: Vec<Tag<'a>>,
    json: Cache<'a>,
}

static INVALID_LINES: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_rows_invalid_total{type=\"zabbixconnector\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&INVALID_LINES); }) }

impl<'a> Rows<'a> {
    /// Empties the arrays, so they can hold rows of another buffer.
    pub fn recycle<'b>(self) -> Rows<'b> {
        Rows { rows: recycle_vec(self.rows), tags: recycle_vec(self.tags), json: self.json.recycle() }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_, 'a>> {
        let mut start = 0;
        self.rows.iter().map(move |r| {
            let tags = &self.tags[start..r.tags_end as usize];
            start = r.tags_end as usize;
            Row { tags, value: r.value, timestamp: r.timestamp }
        })
    }

    /// Parses JSON lines, replacing the current rows. Invalid lines are logged and skipped.
    /// `scratch` holds the prefixed label names.
    pub fn unmarshal(&mut self, s: &'a [u8], scratch: &'a mut Vec<u8>, options: &'a Options) {
        self.rows.clear();
        self.tags.clear();
        // A prefixed name is less than twice as long as the JSON it comes from.
        let mut arena = Arena::new(scratch, 2 * s.len());
        let mut merged = HashMap::new();
        for line in lines(s).filter(|l| !l.is_empty()) {
            let skip = |e: anyhow::Error| {
                errorf!("skipping json line {} because of error: {:#}", q(line), e);
                INVALID_LINES.inc();
            };
            let v = match Value::parse_with(line, &mut self.json) {
                Ok(v) => v,
                Err(e) => {
                    skip(e);
                    continue;
                }
            };
            match int64(&v, "type") {
                Ok(0 | 3) => {
                    let tags_start = self.tags.len();
                    merged.clear();
                    match unmarshal_row(&v, options, &mut self.tags, &mut arena, &mut merged) {
                        Ok((value, timestamp)) => {
                            self.rows.push(RowRec { tags_end: self.tags.len() as u32, value, timestamp });
                        }
                        Err(e) => {
                            self.tags.truncate(tags_start);
                            skip(e);
                        }
                    }
                }
                // Only numeric item values are imported.
                Ok(_) => INVALID_LINES.inc(),
                Err(e) => skip(e.context("missing `type` element")),
            }
            self.json.reclaim(v);
        }
    }
}

/// `prefix` followed by `name`.
fn prefixed<'a>(arena: &mut Arena<'a>, prefix: &[u8], name: &[u8]) -> Cow<'a, [u8]> {
    Cow::Borrowed(arena.alloc(|dst| {
        let len = prefix.len() + name.len();
        dst[..prefix.len()].copy_from_slice(prefix);
        dst[prefix.len()..len].copy_from_slice(name);
        len
    }))
}

/// The bytes of a string member, borrowed from the line unless it has escapes.
fn text<'a>(v: &Value<'a>, key: &str) -> Cow<'a, [u8]> {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        _ => Cow::Borrowed(b""),
    }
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

/// Appends the tags of a line and returns its value and timestamp.
fn unmarshal_row<'a>(
    o: &Value<'a>,
    options: &'a Options,
    tags: &mut Vec<Tag<'a>>,
    arena: &mut Arena<'a>,
    merged: &mut HashMap<Cow<'a, [u8]>, usize>,
) -> Result<(f64, i64)> {
    let Some(host @ Value::Object(_)) = o.get("host") else {
        bail!("missing `host` object");
    };
    let mut add = |key: &'static str, value| tags.push(Tag { key: Cow::Borrowed(key.as_bytes()), value });
    let id = text(host, "host");
    if id.is_empty() {
        bail!("missing `host` element in `host` object");
    }
    add("host", id);
    let name = text(host, "name");
    if name.is_empty() {
        bail!("missing `name` element in `host` object");
    }
    add("hostname", name);
    let name = text(o, "name");
    if name.is_empty() {
        bail!("missing `name` element");
    }
    add("__name__", name);
    let value = float64(o, "value").context("missing `value` element")?;
    let clock = int64(o, "clock").context("missing `clock` element")?;
    let ns = int64(o, "ns").context("missing `ns` element")?;
    let timestamp = clock.wrapping_mul(1000).wrapping_add(ns / 1_000_000);

    if !options.add_groups_value.is_empty() {
        for g in array(o, "groups").context("missing `groups` element")? {
            let k = g.string_bytes().unwrap_or_default();
            if !k.is_empty() {
                let value = Cow::Borrowed(options.add_groups_value.as_bytes());
                tags.push(Tag { key: prefixed(arena, b"group_", k), value });
            }
        }
    }

    let empty_value = options.add_empty_tags_value.as_bytes();
    let separator = options.add_duplicate_tags_separator.as_bytes();
    for t in array(o, "item_tags").context("missing `item_tags` element")? {
        let k = text(t, "tag");
        let mut v = text(t, "value");
        if k.is_empty() || (v.is_empty() && empty_value.is_empty()) {
            continue;
        }
        if v.is_empty() {
            v = Cow::Borrowed(empty_value);
        }
        if !separator.is_empty() {
            // Merge the values of duplicate tags.
            if let Some(&i) = merged.get(&k) {
                let value = tags[i].value.to_mut();
                if !value.is_empty() {
                    value.extend_from_slice(separator);
                }
                value.extend_from_slice(&v);
                continue;
            }
            merged.insert(k.clone(), tags.len());
        }
        tags.push(Tag { key: prefixed(arena, b"tag_", &k), value: v });
    }
    Ok((value, timestamp))
}

impl Recycle for Rows<'static> {
    fn recycle(&mut self) -> bool {
        // `Rows::recycle` has already dropped the arrays which grew too big.
        true
    }
}

#[cfg(test)]
mod tests;
