//! Reading groups and rules from YAML.
use std::collections::BTreeMap;

use anyhow::{Context as _, Result, anyhow, bail};
use esm_gotemplate::time::Duration;
use esm_http::promauth::yaml::{boolean, fill, lenient_mapping, parse_documents, string, string_list};
use esm_http::url::Values;
use esm_runtime::envtemplate;
use esm_util::timeutil::parse_duration;
use yaml_rust2::Yaml;

use super::{DEFAULT_RULE_TYPE, Group, Header, Rule, Type, check_overflow, hash_rule};
use crate::esmalertutil::checksum;

/// `None` for null.
pub fn optional<T>(v: &Yaml, parse: impl FnOnce(&Yaml) -> Result<T>) -> Result<Option<T>> {
    if v.is_null() { Ok(None) } else { parse(v).map(Some) }
}

/// A `promutil.Duration`, which allows units such as days too.
pub fn duration(v: &Yaml, field: &str) -> Result<Option<Duration>> {
    // In Go an overflow gives an arbitrary value, usually a negative one, which isn't allowed for the interval.
    let parse = |v: &Yaml| parse_duration(&string(v, field)?).with_context(|| field.to_owned());
    optional(v, |v| Ok(Duration(parse(v)?)))
}

/// `strconv.ParseInt` with the base 0, which takes the base from the prefix.
fn parse_int(s: &str) -> Option<i64> {
    let (sign, digits) = match s.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", s.strip_prefix('+').unwrap_or(s)),
    };
    let lower = digits.to_ascii_lowercase();
    let (radix, digits) = if let Some(hex) = lower.strip_prefix("0x") {
        (16, hex)
    } else if let Some(binary) = lower.strip_prefix("0b") {
        (2, binary)
    } else if let Some(octal) = lower.strip_prefix("0o").or_else(|| lower.strip_prefix('0').filter(|s| !s.is_empty())) {
        (8, octal)
    } else {
        (10, lower.as_str())
    };
    // Rust would accept another sign.
    if !digits.starts_with(|c: char| c.is_ascii_hexdigit()) {
        return None;
    }
    i64::from_str_radix(&format!("{sign}{digits}"), radix).ok()
}

/// An integer as yaml.v2 reads it. The fraction of other numbers is cut off.
fn integer(v: &Yaml) -> Result<i64> {
    let text = match v {
        Yaml::Real(s) => s.as_str(),
        Yaml::String(s) => bail!("yaml: cannot unmarshal !!str `{s}` into int"),
        _ => bail!("yaml: cannot unmarshal a collection into int"),
    };
    let s = text.replace('_', "");
    if let Some(n) = parse_int(&s) {
        return Ok(n);
    }
    let is_number = s.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
    let n = s.parse::<f64>().ok().filter(|n| is_number && *n < i64::MAX as f64);
    n.map(|n| n as i64).ok_or_else(|| anyhow!("yaml: cannot unmarshal !!str `{text}` into int"))
}

/// The items of a list; null is empty.
pub fn list<'a>(v: &'a Yaml, field: &str) -> Result<&'a [Yaml]> {
    match v {
        Yaml::Array(items) => Ok(items),
        Yaml::Null => Ok(&[]),
        _ => bail!("yaml: field {field} must be a list"),
    }
}

/// A `map[string]string`.
fn string_map(v: &Yaml, field: &str) -> Result<BTreeMap<String, String>> {
    lenient_mapping(v, "map[string]string")?.into_iter().map(|(k, v)| Ok((k, string(v, field)?))).collect()
}

fn headers(v: &Yaml, field: &str) -> Result<Vec<Header>> {
    list(v, field)?.iter().map(|v| Header::parse(&string(v, field)?)).collect()
}

impl Rule {
    pub(super) fn from_yaml(v: &Yaml) -> Result<Rule> {
        let mut r = Rule::default();
        fill(v, "config.Rule", |key, v| {
            match key {
                // Go takes the fields without a tag by their lowercase name. The hash replaces the ID.
                "id" => {}
                "record" => r.record = string(v, key)?,
                "alert" => r.alert = string(v, key)?,
                "expr" => r.expr = string(v, key)?,
                "for" => r.for_ = duration(v, key)?,
                "keep_firing_for" => r.keep_firing_for = duration(v, key)?,
                "labels" => r.labels = string_map(v, key)?,
                "annotations" => r.annotations = string_map(v, key)?,
                "debug" => r.debug = optional(v, |v| boolean(v, key))?,
                "update_entries_limit" => r.update_entries_limit = optional(v, integer)?,
                _ => r.unknown_fields.push(key.to_owned()),
            }
            Ok(true)
        })?;
        r.id = hash_rule(&r);
        Ok(r)
    }
}

impl Group {
    pub(super) fn from_yaml(v: &Yaml) -> Result<Group> {
        let mut g = Group::default();
        fill(v, "config.Group", |key, v| {
            match key {
                "type" => g.kind = optional(v, |v| Type::parse(&string(v, key)?))?.unwrap_or_default(),
                // Go takes the fields without a tag by their lowercase name.
                "file" | "checksum" => {}
                "name" => g.name = string(v, key)?,
                "interval" => g.interval = duration(v, key)?,
                "eval_offset" => g.eval_offset = duration(v, key)?,
                "eval_delay" => g.eval_delay = duration(v, key)?,
                "limit" => g.limit = optional(v, integer)?,
                "rules" => g.rules = list(v, key)?.iter().map(Rule::from_yaml).collect::<Result<_>>()?,
                "concurrency" => g.concurrency = optional(v, integer)?.unwrap_or(0),
                "labels" => g.labels = string_map(v, key)?,
                "params" => {
                    g.params = Values::default();
                    for (name, values) in lenient_mapping(v, "url.Values")? {
                        string_list(values, key)?.iter().for_each(|value| g.params.add(&name, value));
                    }
                }
                "headers" => g.headers = headers(v, key)?,
                "notifier_headers" => g.notifier_headers = headers(v, key)?,
                "eval_alignment" => g.eval_alignment = optional(v, |v| boolean(v, key))?,
                "debug" => g.debug = boolean(v, key)?,
                _ => g.unknown_fields.push(key.to_owned()),
            }
            Ok(true)
        })?;
        if g.kind.name().is_empty() {
            g.kind = Type::raw(&DEFAULT_RULE_TYPE.get());
        }
        g.checksum = checksum(v);
        Ok(g)
    }
}

/// The groups of all the documents of a rule file, whose environment placeholders are replaced.
pub(crate) fn parse_config(data: &[u8]) -> Result<Vec<Group>> {
    let data = envtemplate::replace_bytes(data);
    let mut groups = Vec::new();
    for document in parse_documents(&String::from_utf8_lossy(&data))? {
        let (mut document_groups, mut unknown_fields) = (Vec::new(), Vec::new());
        fill(&document, "config.cfgFile", |key, v| {
            match key {
                "groups" => {
                    document_groups = list(v, key)?.iter().map(Group::from_yaml).collect::<Result<Vec<_>>>()?;
                }
                _ => unknown_fields.push(key.to_owned()),
            }
            Ok(true)
        })?;
        check_overflow(&unknown_fields, "config")?;
        groups.append(&mut document_groups);
    }
    Ok(groups)
}
