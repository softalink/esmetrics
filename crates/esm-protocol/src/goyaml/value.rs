//! `yaml.Unmarshal` into `any` and `yaml.Marshal` of the result.
use std::cmp::Ordering;

use anyhow::Result;
use esm_runtime::gofmt::format_g;

use super::{Node, Resolved, parse, scalar};

/// A document decoded without a schema.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    /// A scalar as it is marshaled.
    Scalar(String),
    /// A string with several lines, which is marshaled as a literal block.
    Block(String),
    Seq(Vec<Value>),
    /// Keys as they are marshaled, and values.
    Map(Vec<(String, Value)>),
}

fn from_scalar(node: &Node) -> Option<Value> {
    Some(match node.resolve()? {
        Resolved::Null => Value::Null,
        Resolved::Bool(v) => Value::Scalar(v.to_string()),
        Resolved::Int(v) => Value::Scalar(v.to_string()),
        Resolved::Float(v) if v.is_nan() => Value::Scalar(".nan".to_owned()),
        Resolved::Float(v) if v.is_infinite() => Value::Scalar(if v > 0.0 { ".inf" } else { "-.inf" }.to_owned()),
        Resolved::Float(v) => Value::Scalar(format_g(v)),
        Resolved::Str(s) => Value::string(s),
    })
}

/// Whether yaml.v2 marshals `s` as a literal block.
fn is_block(s: &str) -> bool {
    let is_printable = |c: char| c == '\n' || (!c.is_control() && c != '\u{feff}');
    s.contains('\n') && s.chars().all(is_printable) && !s.contains(" \n") && !s.ends_with(' ')
}

/// The header of the literal block with the contents `s`, and its lines without indentation.
fn block_lines(s: &str) -> Vec<String> {
    let indent = if s.starts_with([' ', '\n']) { "2" } else { "" };
    let (body, chomping) = match s.strip_suffix('\n') {
        None => (s, "-"),
        Some(body) if body.is_empty() || body.ends_with('\n') => (body, "+"),
        Some(body) => (body, ""),
    };
    std::iter::once(format!("|{indent}{chomping}")).chain(body.split('\n').map(str::to_owned)).collect()
}

/// Empty lines, which only blocks have, stay empty.
fn indented(indent: &str, line: &str) -> String {
    if line.is_empty() { String::new() } else { format!("{indent}{line}") }
}

/// An entry of a map: its key without quotes, which defines the order, the marshaled key and the value.
type Entry = (String, String, Value);

fn put(entries: &mut Vec<Entry>, key: &Node, value: &Node) -> Result<()> {
    let raw_key = match key.resolve() {
        Some(Resolved::Str(s)) => Some(s.to_owned()),
        _ => None,
    };
    let key = match Value::from_node(key)? {
        Value::Null => "null".to_owned(),
        Value::Scalar(key) => key,
        Value::Block(key) => scalar(&key, false),
        key => scalar(key.to_yaml().trim_end(), false),
    };
    let value = Value::from_node(value)?;
    match entries.iter_mut().find(|(_, k, _)| *k == key) {
        Some(entry) => entry.2 = value,
        None => entries.push((raw_key.unwrap_or_else(|| key.clone()), key, value)),
    }
    Ok(())
}

/// Compares keys as the `keyList` of yaml.v2 does for strings: letters go last, and digits are
/// compared as numbers. Translated from sorter.go of gopkg.in/yaml.v2, Copyright 2011-2016 Canonical Ltd.,
/// Apache License 2.0.
fn compare_keys(a: &str, b: &str) -> Ordering {
    let (ar, br): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let Some(i) = ar.iter().zip(&br).position(|(a, b)| a != b) else { return ar.len().cmp(&br.len()) };
    let (al, bl) = (ar[i].is_alphabetic(), br[i].is_alphabetic());
    if al && bl {
        return ar[i].cmp(&br[i]);
    }
    if al || bl {
        return if bl { Ordering::Less } else { Ordering::Greater };
    }
    let has_zero = ar[i] == '0' || br[i] == '0';
    let after_digit = ar[..i].iter().rev().take_while(|c| c.is_ascii_digit()).any(|c| *c != '0');
    let start = i64::from(has_zero && after_digit);
    let number = |s: &[char]| {
        let digits = s.iter().map_while(|c| c.to_digit(10));
        digits.fold((start, 0), |(n, len), d| (n.wrapping_mul(10).wrapping_add(d.into()), len + 1))
    };
    number(&ar[i..]).cmp(&number(&br[i..])).then(ar[i].cmp(&br[i]))
}

impl Value {
    pub fn string(s: &str) -> Self {
        if is_block(s) { Self::Block(s.to_owned()) } else { Self::Scalar(scalar(s, false)) }
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        Self::from_node(&parse(data)?)
    }

    fn from_node(node: &Node) -> Result<Self> {
        if let Some(v) = from_scalar(node) {
            return Ok(v);
        }
        match node {
            Node::Seq(items) => Ok(Self::Seq(items.iter().map(Self::from_node).collect::<Result<_>>()?)),
            Node::Map(pairs) => {
                let mut entries = Vec::new();
                for (k, v) in pairs {
                    if k.is_merge_key() {
                        for (k, v) in v.merged_maps()?.into_iter().flatten() {
                            put(&mut entries, k, v)?;
                        }
                    } else {
                        put(&mut entries, k, v)?;
                    }
                }
                entries.sort_by(|a, b| compare_keys(&a.0, &b.0));
                Ok(Self::Map(entries.into_iter().map(|(_, key, value)| (key, value)).collect()))
            }
            Node::Scalar { .. } => Ok(Self::Null),
        }
    }

    /// The text of a value which fits in the line of its key or list item.
    fn inline(&self) -> Option<&str> {
        match self {
            Self::Null => Some("null"),
            Self::Scalar(s) => Some(s),
            Self::Block(_) => None,
            Self::Seq(items) => items.is_empty().then_some("[]"),
            Self::Map(entries) => entries.is_empty().then_some("{}"),
        }
    }

    fn lines(&self) -> Vec<String> {
        if let Some(s) = self.inline() {
            return vec![s.to_owned()];
        }
        let mut lines = Vec::new();
        match self {
            Self::Seq(items) => {
                for item in items {
                    let prefixed = |(i, line): (usize, &String)| indented(if i == 0 { "- " } else { "  " }, line);
                    lines.extend(item.lines().iter().enumerate().map(prefixed));
                }
            }
            Self::Map(entries) => {
                for (key, value) in entries {
                    if let Some(s) = value.inline() {
                        lines.push(format!("{key}: {s}"));
                        continue;
                    }
                    let mut value_lines = value.lines();
                    if matches!(value, Self::Block(_)) {
                        lines.push(format!("{key}: {}", value_lines.remove(0)));
                    } else {
                        lines.push(format!("{key}:"));
                    }
                    // Lists aren't indented.
                    let indent = if matches!(value, Self::Seq(_)) { "" } else { "  " };
                    lines.extend(value_lines.iter().map(|line| indented(indent, line)));
                }
            }
            Self::Block(s) => lines = block_lines(s),
            Self::Null | Self::Scalar(_) => {}
        }
        lines
    }

    pub fn to_yaml(&self) -> String {
        self.lines().join("\n") + "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected documents are the output of yaml.v2.
    #[test]
    fn reformat() {
        let f = |s: &str, want: &str| assert_eq!(Value::parse(s.as_bytes()).unwrap().to_yaml(), want, "{s:?}");
        f("", "null\n");
        f("[]", "[]\n");
        f("a: {}", "a: {}\n");
        f(
            "- target_label: foo\n  source_labels: [a, 'b']\n  action: replace\n  replacement: '1'\n  modulus: 0x10\n",
            "- action: replace\n  modulus: 16\n  replacement: \"1\"\n  source_labels:\n  - a\n  - b\n  target_label: foo\n",
        );
        f("- a: yes\n  b: 1.5\n  c: ~\n", "- a: true\n  b: 1.5\n  c: null\n");
        f(
            "- [x, [y, z]]\n- m: {k: {b2: v, b10: w, B: x}}\n",
            "- - x\n  - - true\n    - z\n- m:\n    k:\n      B: x\n      b2: v\n      b10: w\n",
        );
        f("- if: |\n    {a=\"b\"}\n  regex: 'x|\n\n    y'\n", "- if: |\n    {a=\"b\"}\n  regex: |-\n    x|\n    y\n");
        // The quotes don't count for the order of the keys.
        f("'y': 1\nx: 2\nb10: 3\nb2: 4\n", "b2: 4\nb10: 3\nx: 2\n\"y\": 1\n");
        f("- &x {a: 1, b: 2}\n- <<: *x\n  b: 3\n", "- a: 1\n  b: 2\n- a: 1\n  b: 3\n");
    }

    #[test]
    fn multi_line_strings() {
        let f = |s: &str, want: &str| {
            let map = |key: &str| Value::Map(vec![(key.to_owned(), Value::string(s))]);
            let entries = [("k", Value::string(s)), ("l", Value::Seq(vec![Value::string(s)])), ("m", map("o"))];
            let doc = Value::Seq(vec![Value::Map(entries.map(|(k, v)| (k.to_owned(), v)).into())]);
            assert_eq!(doc.to_yaml(), want, "{s:?}");
        };
        f("a\n", "- k: |\n    a\n  l:\n  - |\n    a\n  m:\n    o: |\n      a\n");
        f("a\nb", "- k: |-\n    a\n    b\n  l:\n  - |-\n    a\n    b\n  m:\n    o: |-\n      a\n      b\n");
        f("a\n\n", "- k: |+\n    a\n\n  l:\n  - |+\n    a\n\n  m:\n    o: |+\n      a\n\n");
        f("\n", "- k: |2+\n\n  l:\n  - |2+\n\n  m:\n    o: |2+\n\n");
        f(
            " a\n\nb\n",
            "- k: |2\n     a\n\n    b\n  l:\n  - |2\n     a\n\n    b\n  m:\n    o: |2\n       a\n\n      b\n",
        );
        // These can't be represented by a literal block.
        for s in ["a \nb\n", "a\nb ", "a\tb\nc\n", "a\r\nb"] {
            assert_eq!(Value::string(s), Value::Scalar(scalar(s, false)), "{s:?}");
        }
    }
}
