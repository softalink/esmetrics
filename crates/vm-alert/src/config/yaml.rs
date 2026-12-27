//! Reading groups and rules from YAML.
use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use vm_gotemplate::time::Duration;
use vm_http::promauth::yaml::{boolean, fill, mapping, parse_documents, string, string_list};
use vm_http::url::Values;
use vm_protocol::promutil;
use vm_runtime::envtemplate;
use yaml_rust2::Yaml;

use super::{DEFAULT_RULE_TYPE, Group, Header, Rule, Type, check_overflow, hash_rule};
use crate::vmalertutil::checksum;

/// `None` for null.
pub fn optional<T>(v: &Yaml, parse: impl FnOnce(&Yaml) -> Result<T>) -> Result<Option<T>> {
    if v.is_null() { Ok(None) } else { parse(v).map(Some) }
}

/// A `promutil.Duration`, which allows units such as days too.
pub fn duration(v: &Yaml, field: &str) -> Result<Option<Duration>> {
    optional(v, |v| Ok(Duration(promutil::Duration::parse(&string(v, field)?)?.nanos)))
}

fn integer(v: &Yaml, field: &str) -> Result<i64> {
    let s = string(v, field)?;
    s.parse().map_err(|_| anyhow!("yaml: cannot unmarshal {s:?} into field {field} of type int"))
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
pub fn string_map(v: &Yaml, field: &str) -> Result<BTreeMap<String, String>> {
    mapping(v, "map[string]string")?.into_iter().map(|(k, v)| Ok((k, string(v, field)?))).collect()
}

fn headers(v: &Yaml, field: &str) -> Result<Vec<Header>> {
    list(v, field)?.iter().map(|v| Header::parse(&string(v, field)?)).collect()
}

impl Rule {
    pub(super) fn from_yaml(v: &Yaml) -> Result<Rule> {
        let mut r = Rule::default();
        fill(v, "config.Rule", |key, v| {
            match key {
                "record" => r.record = string(v, key)?,
                "alert" => r.alert = string(v, key)?,
                "expr" => r.expr = string(v, key)?,
                "for" => r.for_ = duration(v, key)?,
                "keep_firing_for" => r.keep_firing_for = duration(v, key)?,
                "labels" => r.labels = string_map(v, key)?,
                "annotations" => r.annotations = string_map(v, key)?,
                "debug" => r.debug = optional(v, |v| boolean(v, key))?,
                "update_entries_limit" => r.update_entries_limit = optional(v, |v| integer(v, key))?,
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
                "limit" => g.limit = optional(v, |v| integer(v, key))?,
                "rules" => g.rules = list(v, key)?.iter().map(Rule::from_yaml).collect::<Result<_>>()?,
                "concurrency" => g.concurrency = optional(v, |v| integer(v, key))?.unwrap_or(0),
                "labels" => g.labels = string_map(v, key)?,
                "params" => {
                    g.params = Values::default();
                    for (name, values) in mapping(v, "url.Values")? {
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
        let mut unknown_fields = Vec::new();
        fill(&document, "config.cfgFile", |key, v| {
            match key {
                "groups" => {
                    for v in list(v, key)? {
                        groups.push(Group::from_yaml(v)?);
                    }
                }
                _ => unknown_fields.push(key.to_owned()),
            }
            Ok(true)
        })?;
        check_overflow(&unknown_fields, "config")?;
    }
    Ok(groups)
}
