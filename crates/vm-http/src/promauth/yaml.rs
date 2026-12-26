//! Reading YAML configs with `yaml.UnmarshalStrict` behaviour: unknown fields are errors and
//! scalars convert to the field type. Shared with the other config parsers.
use anyhow::{Result, anyhow, bail};
use yaml_rust2::{Yaml, YamlLoader};

/// The first document of `data`; [`Yaml::Null`] if it is empty.
pub fn parse(data: &str) -> Result<Yaml> {
    let docs = YamlLoader::load_from_str(data).map_err(|e| anyhow!("yaml: {e}"))?;
    Ok(docs.into_iter().next().unwrap_or(Yaml::Null))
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

pub fn boolean(value: &Yaml, field: &str) -> Result<bool> {
    Ok(match value {
        Yaml::Boolean(b) => *b,
        Yaml::Null => false,
        // YAML 1.1 booleans, which yaml.v2 accepts.
        Yaml::String(s) if ["y", "yes", "on"].iter().any(|v| s.eq_ignore_ascii_case(v)) => true,
        Yaml::String(s) if ["n", "no", "off"].iter().any(|v| s.eq_ignore_ascii_case(v)) => false,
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
