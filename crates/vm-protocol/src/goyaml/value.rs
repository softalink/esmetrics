//! `yaml.Unmarshal` into `any` and `yaml.Marshal` of the result.
use std::cmp::Ordering;

use anyhow::Result;
use vm_runtime::gofmt::format_g;

use super::{Node, Resolved, parse, scalar};

/// A document decoded without a schema.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    /// A scalar as it is marshaled.
    Scalar(String),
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

fn put(entries: &mut Vec<(String, Value)>, key: &Node, value: &Node) -> Result<()> {
    let key = match Value::from_node(key)? {
        Value::Null => "null".to_owned(),
        Value::Scalar(key) => key,
        key => scalar(key.to_yaml().trim_end(), false),
    };
    let value = Value::from_node(value)?;
    match entries.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key, value)),
    }
    Ok(())
}

/// Compares keys as the `keyList` of yaml.v2 does for strings: letters go last, and digits are
/// compared as numbers.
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
        Self::Scalar(scalar(s, false))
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
                Ok(Self::Map(entries))
            }
            Node::Scalar { .. } => Ok(Self::Null),
        }
    }

    /// The text of a value which fits in the line of its key or list item.
    fn inline(&self) -> Option<&str> {
        match self {
            Self::Null => Some("null"),
            Self::Scalar(s) => Some(s),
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
                    let prefixed = |(i, line)| format!("{}{line}", if i == 0 { "- " } else { "  " });
                    lines.extend(item.lines().into_iter().enumerate().map(prefixed));
                }
            }
            Self::Map(entries) => {
                for (key, value) in entries {
                    if let Some(s) = value.inline() {
                        lines.push(format!("{key}: {s}"));
                        continue;
                    }
                    lines.push(format!("{key}:"));
                    // Lists aren't indented.
                    let indent = if matches!(value, Self::Map(_)) { "  " } else { "" };
                    lines.extend(value.lines().iter().map(|line| format!("{indent}{line}")));
                }
            }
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
        f("- &x {a: 1, b: 2}\n- <<: *x\n  b: 3\n", "- a: 1\n  b: 2\n- a: 1\n  b: 3\n");
    }
}
