//! Reading YAML configs with `yaml.UnmarshalStrict` behaviour: unknown fields are errors and
//! scalars convert to the field type. Shared with the other config parsers.
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, anyhow, bail};
use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

mod loader;

/// The first document of `data`; [`Yaml::Null`] if it is empty.
///
/// As yaml.v2 needs the source text of a scalar to fill a string field, plain scalars which
/// aren't null are [`Yaml::Real`] with that text, and [`Yaml::String`] means quoted or `!!str`.
pub fn parse(data: &str) -> Result<Yaml> {
    Ok(loader::load(data, true)?.into_iter().next().unwrap_or(Yaml::Null))
}

/// All the documents of `data` as `yaml.Unmarshal` reads them: of equal keys of a mapping the last one wins, while
/// [`parse`] refuses them like `yaml.UnmarshalStrict`.
pub fn parse_documents(data: &str) -> Result<Vec<Yaml>> {
    loader::load(data, false)
}

fn kind(value: &Yaml) -> &'static str {
    match value {
        Yaml::Array(_) => "!!seq",
        Yaml::Hash(_) => "!!map",
        _ => "value",
    }
}

fn mismatch(value: &Yaml, field: &str, expected: &str) -> anyhow::Error {
    anyhow!("yaml: cannot unmarshal {} into field {field} of type {expected}", kind(value))
}

/// A scalar as a string; null is empty.
pub fn string(value: &Yaml, field: &str) -> Result<String> {
    Ok(match value {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(n) => n.to_string(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Null => String::new(),
        _ => return Err(mismatch(value, field, "string")),
    })
}

const TRUE: [&str; 11] = ["y", "Y", "yes", "Yes", "YES", "true", "True", "TRUE", "on", "On", "ON"];
const FALSE: [&str; 11] = ["n", "N", "no", "No", "NO", "false", "False", "FALSE", "off", "Off", "OFF"];

pub fn boolean(value: &Yaml, field: &str) -> Result<bool> {
    Ok(match value {
        Yaml::Boolean(b) => *b,
        Yaml::Null => false,
        // The YAML 1.1 booleans of yaml.v2; quoted ones are strings.
        Yaml::Real(s) if TRUE.contains(&s.as_str()) => true,
        Yaml::Real(s) if FALSE.contains(&s.as_str()) => false,
        _ => return Err(mismatch(value, field, "bool")),
    })
}

pub fn string_list(value: &Yaml, field: &str) -> Result<Vec<String>> {
    match value {
        Yaml::Array(items) => items.iter().map(|v| string(v, field)).collect(),
        Yaml::Null => Ok(Vec::new()),
        _ => Err(mismatch(value, field, "[]string")),
    }
}

/// Whether `key` is an unquoted `<<`.
fn is_merge_key(key: &Yaml) -> bool {
    matches!(key, Yaml::Real(s) if s == "<<")
}

/// Calls `f` for every entry of the mapping `map`, replacing merge keys by the entries of the
/// merged mappings in yaml.v2's order: whatever comes later wins.
fn for_each_entry<'a>(map: &'a Hash, f: &mut dyn FnMut(&'a Yaml, &'a Yaml) -> Result<()>) -> Result<()> {
    for (key, value) in map {
        if !is_merge_key(key) {
            f(key, value)?;
            continue;
        }
        let not_a_map = || anyhow!("yaml: map merge requires map or sequence of maps as the value");
        match value {
            Yaml::Hash(merged) => for_each_entry(merged, f)?,
            // The earlier maps of a list take precedence, so they go last.
            Yaml::Array(items) => {
                for item in items.iter().rev() {
                    let Yaml::Hash(merged) = item else { return Err(not_a_map()) };
                    for_each_entry(merged, f)?;
                }
            }
            _ => return Err(not_a_map()),
        }
    }
    Ok(())
}

fn as_hash<'a>(value: &'a Yaml, type_name: &str) -> Result<Option<&'a Hash>> {
    match value {
        Yaml::Hash(h) => Ok(Some(h)),
        Yaml::Null => Ok(None),
        _ => bail!("yaml: cannot unmarshal {} into {type_name}", kind(value)),
    }
}

/// The entries of a mapping which fills a Go map, in document order; null is empty. Merge keys
/// are expanded, and a key set twice by them is an error, as in strict yaml.v2.
pub fn mapping<'a>(value: &'a Yaml, type_name: &str) -> Result<Vec<(String, &'a Yaml)>> {
    let mut entries = Vec::new();
    let Some(h) = as_hash(value, type_name)? else { return Ok(entries) };
    let mut seen = HashSet::new();
    for_each_entry(h, &mut |k, v| {
        let key = string(k, "key")?;
        if !seen.insert(key.clone()) {
            bail!("yaml: key {:?} already set in map", shown_key(&key));
        }
        entries.push((key, v));
        Ok(())
    })?;
    Ok(entries)
}

/// Like [`mapping`], but of equal keys the last one wins, as in yaml.v2 which isn't strict.
pub fn lenient_mapping<'a>(value: &'a Yaml, type_name: &str) -> Result<BTreeMap<String, &'a Yaml>> {
    let mut entries = BTreeMap::new();
    let Some(h) = as_hash(value, type_name)? else { return Ok(entries) };
    for_each_entry(h, &mut |k, v| {
        entries.insert(string(k, "key")?, v);
        Ok(())
    })?;
    Ok(entries)
}

/// A key as errors may show it. Without a space after its colon, `password:x` in a flow mapping
/// is one key which holds the value.
fn shown_key(key: &str) -> Cow<'_, str> {
    match key.split_once(':') {
        Some((name, _)) => format!("{name}:xxxxx").into(),
        None => key.into(),
    }
}

/// Fills a struct from a mapping; `set` returns false for unknown fields. With merge keys it may
/// set a field several times.
pub fn fill(value: &Yaml, type_name: &str, mut set: impl FnMut(&str, &Yaml) -> Result<bool>) -> Result<()> {
    let Some(h) = as_hash(value, type_name)? else { return Ok(()) };
    for_each_entry(h, &mut |k, v| {
        let key = string(k, "key")?;
        if !set(&key, v)? {
            bail!("yaml: field {} not found in type {type_name}", shown_key(&key));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests;
