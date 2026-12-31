//! Decoding of the config with the errors of `yaml.UnmarshalStrict`, which name the line.
use std::collections::HashMap;

use anyhow::{Result, anyhow};
use esm_http::promauth::yaml;
use yaml_rust2::Yaml;
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::Marker;

/// A value of the wrong type or an unknown field. The line is looked up when the error is reported.
#[derive(Debug)]
struct TypeError {
    /// The address of the value in the parsed document.
    node: usize,
    message: String,
}

impl std::fmt::Display for TypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TypeError {}

fn address(v: &Yaml) -> usize {
    std::ptr::from_ref(v).addr()
}

/// Parses `data` and converts it with `decode`.
pub(super) fn unmarshal<T>(data: &str, decode: impl FnOnce(&Yaml) -> Result<T>) -> Result<T> {
    let doc = yaml::parse(data)?;
    decode(&doc).map_err(|err| match err.downcast_ref::<TypeError>() {
        Some(e) => {
            let line = lines(data, &doc).get(&e.node).copied().unwrap_or(1);
            anyhow!("yaml: unmarshal errors:\n  line {line}: {}", e.message)
        }
        None => err,
    })
}

/// The lines where the nodes of a document start, in the order of the nodes. Aliases come without children.
#[derive(Default)]
struct LineCollector {
    nodes: Vec<(usize, bool)>,
    is_done: bool,
}

impl MarkedEventReceiver for LineCollector {
    fn on_event(&mut self, event: Event, mark: Marker) {
        match event {
            _ if self.is_done => {}
            Event::Scalar(..) | Event::SequenceStart(..) | Event::MappingStart(..) => {
                self.nodes.push((mark.line(), false));
            }
            Event::Alias(_) => self.nodes.push((mark.line(), true)),
            Event::DocumentEnd => self.is_done = true,
            _ => {}
        }
    }
}

/// The lines of the nodes of `doc`, which is the parsed `data`, by their address.
fn lines(data: &str, doc: &Yaml) -> HashMap<usize, usize> {
    fn visit(node: &Yaml, nodes: &mut impl Iterator<Item = (usize, bool)>, out: &mut HashMap<usize, usize>) {
        let Some((line, is_alias)) = nodes.next() else { return };
        out.insert(address(node), line);
        match node {
            _ if is_alias => {}
            Yaml::Array(items) => items.iter().for_each(|v| visit(v, nodes, out)),
            Yaml::Hash(map) => map.iter().for_each(|(k, v)| {
                visit(k, nodes, out);
                visit(v, nodes, out);
            }),
            _ => {}
        }
    }
    let mut collector = LineCollector::default();
    let mut out = HashMap::new();
    if Parser::new_from_str(data).load(&mut collector, true).is_ok() {
        visit(doc, &mut collector.nodes.into_iter(), &mut out);
    }
    out
}

/// The types whose misplaced scalars may be secrets, so errors don't show them.
const SECRET_TYPES: [&str; 3] = ["main.UserInfo", "main.JWTConfig", "main.ssoOIDCConfig"];

/// The error for a value which can't be stored in the Go type `into`.
pub(super) fn mismatch(v: &Yaml, into: &str) -> anyhow::Error {
    let scalar = |tag: &str, text: &str| {
        if SECRET_TYPES.contains(&into) {
            return format!("!!{tag}");
        }
        let short: String = text.chars().take(7).collect();
        if text.len() > 10 { format!("!!{tag} `{short}...`") } else { format!("!!{tag} `{text}`") }
    };
    let what = match v {
        Yaml::Array(_) => "!!seq".to_owned(),
        Yaml::Hash(_) => "!!map".to_owned(),
        Yaml::Real(text) if yaml::boolean(v, "").is_ok() => scalar("bool", text),
        Yaml::Real(text) if parse_int(text).is_some() => scalar("int", text),
        Yaml::Real(text) if text.parse::<f64>().is_ok() => scalar("float", text),
        Yaml::Real(text) | Yaml::String(text) => scalar("str", text),
        _ => "!!null".to_owned(),
    };
    TypeError { node: address(v), message: format!("cannot unmarshal {what} into {into}") }.into()
}

/// Fills a struct from a mapping. `set` returns false for unknown fields.
pub(super) fn fill(v: &Yaml, go_type: &str, mut set: impl FnMut(&str, &Yaml) -> Result<bool>) -> Result<()> {
    if !matches!(v, Yaml::Hash(_) | Yaml::Null) {
        return Err(mismatch(v, go_type));
    }
    yaml::fill(v, go_type, |key, value| {
        if set(key, value)? {
            return Ok(true);
        }
        // Without a space after its colon, `password:x` in a flow mapping is a key which holds the value.
        let key = key.split_once(':').map_or(key.to_owned(), |(name, _)| format!("{name}:xxxxx"));
        Err(TypeError { node: address(value), message: format!("field {key} not found in type {go_type}") }.into())
    })
}

/// A scalar; null is empty.
pub(super) fn string(v: &Yaml) -> Result<String> {
    yaml::string(v, "").map_err(|_| mismatch(v, "string"))
}

pub(super) fn boolean(v: &Yaml) -> Result<bool> {
    yaml::boolean(v, "").map_err(|_| mismatch(v, "bool"))
}

/// The integers of YAML 1.1.
fn parse_int(text: &str) -> Option<i64> {
    let text = text.replace('_', "");
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.strip_prefix('+').unwrap_or(&text)),
    };
    let radix = |prefix: &str, radix| Some((digits.strip_prefix(prefix)?, radix));
    let (digits, radix) = radix("0x", 16)
        .or_else(|| radix("0b", 2))
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0", 8).filter(|(rest, _)| !rest.is_empty()))
        .unwrap_or((digits, 10));
    if !digits.starts_with(|c: char| c.is_ascii_hexdigit()) {
        return None;
    }
    i64::from_str_radix(&format!("{sign}{digits}"), radix).ok()
}

/// An integer in the range of the Go type `into`; null is 0.
fn integer(v: &Yaml, into: &str, range: std::ops::RangeInclusive<i64>) -> Result<i64> {
    let n = match v {
        Yaml::Null => Some(0),
        // Like yaml.v2, drops the fraction of a float.
        Yaml::Real(text) => {
            parse_int(text).or_else(|| text.parse::<f64>().ok().filter(|f| f.abs() < i64::MAX as f64).map(|f| f as i64))
        }
        _ => None,
    };
    n.filter(|n| range.contains(n)).ok_or_else(|| mismatch(v, into))
}

pub(super) fn int(v: &Yaml) -> Result<i64> {
    integer(v, "int", i64::MIN..=i64::MAX)
}

pub(super) fn uint32(v: &Yaml) -> Result<u32> {
    let n = integer(v, "uint32", 0..=i64::from(u32::MAX))?;
    Ok(u32::try_from(n).unwrap_or_default())
}

/// The items of a list; null is empty.
pub(super) fn list<'a>(v: &'a Yaml, go_type: &str) -> Result<&'a [Yaml]> {
    match v {
        Yaml::Array(items) => Ok(items),
        Yaml::Null => Ok(&[]),
        _ => Err(mismatch(v, go_type)),
    }
}

/// A list of strings. As in yaml.v2, a scalar isn't a list.
pub(super) fn string_list(v: &Yaml) -> Result<Vec<String>> {
    list(v, "[]string")?.iter().map(string).collect()
}

pub(super) fn int_list(v: &Yaml) -> Result<Vec<i64>> {
    list(v, "[]int")?.iter().map(int).collect()
}

/// `None` for null, which leaves a Go pointer or slice nil.
pub(super) fn optional<T>(v: &Yaml, decode: impl FnOnce(&Yaml) -> Result<T>) -> Result<Option<T>> {
    if v.is_null() { Ok(None) } else { decode(v).map(Some) }
}

/// A mapping of strings, sorted by key.
pub(super) fn string_map(v: &Yaml) -> Result<std::collections::BTreeMap<String, String>> {
    if !matches!(v, Yaml::Hash(_) | Yaml::Null) {
        return Err(mismatch(v, "map[string]string"));
    }
    yaml::mapping(v, "map[string]string")?.into_iter().map(|(k, v)| Ok((k, string(v)?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_like_yaml_v2() {
        for (text, want) in [
            ("5", Some(5)),
            ("-5", Some(-5)),
            ("+5", Some(5)),
            ("1_000", Some(1000)),
            ("0x10", Some(16)),
            ("010", Some(8)),
            ("0", Some(0)),
            ("0b11", Some(3)),
            ("5.0", Some(5)),
            ("--5", None),
            ("", None),
            ("abc", None),
            ("1e300", None),
        ] {
            assert_eq!(int(&Yaml::Real(text.to_owned())).ok(), want, "{text}");
        }
        assert!(int(&Yaml::String("5".to_owned())).is_err());
        assert!(uint32(&Yaml::Real("-1".to_owned())).is_err());
    }

    #[test]
    fn errors_name_the_line() {
        let decode = |v: &Yaml| {
            fill(v, "main.T", |key, v| match key {
                "a" | "b" => int(v).map(|_| true),
                "u" => fill(v, "main.UserInfo", |_, _| Ok(true)).map(|()| true),
                _ => Ok(false),
            })
        };
        for (data, want) in [
            ("a: 1\nb: x", "yaml: unmarshal errors:\n  line 2: cannot unmarshal !!str `x` into int"),
            ("a: [1]", "yaml: unmarshal errors:\n  line 1: cannot unmarshal !!seq into int"),
            ("a: 1\n\nc: 2", "yaml: unmarshal errors:\n  line 3: field c not found in type main.T"),
            ("foobar", "yaml: unmarshal errors:\n  line 1: cannot unmarshal !!str `foobar` into main.T"),
            ("u: hunter2", "yaml: unmarshal errors:\n  line 1: cannot unmarshal !!str into main.UserInfo"),
        ] {
            assert_eq!(unmarshal(data, decode).unwrap_err().to_string(), want);
        }
    }
}
