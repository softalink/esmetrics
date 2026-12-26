//! Reading YAML configs with `yaml.UnmarshalStrict` behaviour: unknown fields are errors and
//! scalars convert to the field type. Shared with the other config parsers.
use anyhow::{Result, anyhow, bail};
use yaml_rust2::Yaml;

mod loader;

/// The first document of `data`; [`Yaml::Null`] if it is empty.
///
/// As yaml.v2 needs the source text of a scalar to fill a string field, plain scalars which
/// aren't null are [`Yaml::Real`] with that text, and [`Yaml::String`] means quoted or `!!str`.
pub fn parse(data: &str) -> Result<Yaml> {
    loader::load(data)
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

/// The entries of a mapping in document order; null is empty.
pub fn mapping<'a>(value: &'a Yaml, type_name: &str) -> Result<Vec<(String, &'a Yaml)>> {
    match value {
        Yaml::Hash(h) => h.iter().map(|(k, v)| Ok((string(k, "key")?, v))).collect(),
        Yaml::Null => Ok(Vec::new()),
        _ => bail!("yaml: cannot unmarshal {} into {type_name}", kind(value)),
    }
}

/// Fills a struct from a mapping; `set` returns false for unknown fields.
pub fn fill(value: &Yaml, type_name: &str, mut set: impl FnMut(&str, &Yaml) -> Result<bool>) -> Result<()> {
    for (key, value) in mapping(value, type_name)? {
        if !set(&key, value)? {
            bail!("yaml: field {key} not found in type {type_name}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
