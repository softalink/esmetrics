//! The parts of `gopkg.in/yaml.v2` behaviour the configs depend on: YAML 1.1 scalar resolution
//! when parsing and its scalar styles when marshaling.
mod value;

use std::collections::BTreeMap;
use std::fmt::Write;

use anyhow::{Result, anyhow, bail};
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

pub use value::Value;

/// A parsed YAML node. `plain` scalars are subject to type resolution.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Scalar { value: String, plain: bool },
    Seq(Vec<Node>),
    Map(Vec<(Node, Node)>),
}

/// The type of a scalar.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Resolved<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
}

/// Resolves a plain scalar as yaml.v2 does.
pub(crate) fn resolve_plain(s: &str) -> Resolved<'_> {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Resolved::Null,
        "y" | "Y" | "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => {
            return Resolved::Bool(true);
        }
        "n" | "N" | "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => {
            return Resolved::Bool(false);
        }
        ".nan" | ".NaN" | ".NAN" => return Resolved::Float(f64::NAN),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => return Resolved::Float(f64::INFINITY),
        "-.inf" | "-.Inf" | "-.INF" => return Resolved::Float(f64::NEG_INFINITY),
        _ => {}
    }
    if !s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
        return Resolved::Str(s);
    }
    let plain = s.replace('_', "");
    let (sign, digits) = match plain.as_bytes().first() {
        Some(b'-') => (-1, &plain[1..]),
        Some(b'+') => (1, &plain[1..]),
        _ => (1, plain.as_str()),
    };
    let radix = [("0x", 16), ("0o", 8), ("0b", 2)].iter().find_map(|&(p, r)| Some((digits.strip_prefix(p)?, r)));
    let (digits, radix) = radix.unwrap_or(match digits.strip_prefix('0') {
        Some(rest) if !rest.is_empty() => (rest, 8),
        _ => (digits, 10),
    });
    if let Ok(v) = i64::from_str_radix(digits, radix)
        && digits.starts_with(|c: char| c.is_ascii_hexdigit())
    {
        return Resolved::Int(sign * v);
    }
    let float_chars = plain.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    match plain.parse::<f64>() {
        Ok(v) if float_chars => Resolved::Float(v),
        _ => Resolved::Str(s),
    }
}

impl Node {
    /// The type of a scalar node; `None` for collections.
    pub fn resolve(&self) -> Option<Resolved<'_>> {
        match self {
            Node::Scalar { value, plain: true } => Some(resolve_plain(value)),
            Node::Scalar { value, .. } => Some(Resolved::Str(value)),
            _ => None,
        }
    }

    /// Whether the node is a merge key, an unquoted or `!!merge` `<<`.
    pub fn is_merge_key(&self) -> bool {
        matches!(self, Node::Scalar { value, plain: true } if value == "<<")
    }

    /// The maps a merge key with this value merges, in the order yaml.v2 applies them.
    pub fn merged_maps(&self) -> Result<Vec<&[(Node, Node)]>> {
        fn map(n: &Node) -> Result<&[(Node, Node)]> {
            match n {
                Node::Map(m) => Ok(m.as_slice()),
                _ => bail!("yaml: map merge requires map or sequence of maps as the value"),
            }
        }
        match self {
            // The earlier maps of a list take precedence, so they go last.
            Node::Seq(items) => items.iter().rev().map(map).collect(),
            _ => Ok(vec![map(self)?]),
        }
    }

    pub fn is_null(&self) -> bool {
        self.resolve() == Some(Resolved::Null)
    }

    /// The node as a Go `string` field accepts it: any scalar but null.
    pub fn as_string(&self) -> Result<String> {
        match self {
            Node::Scalar { .. } if self.is_null() => Ok(String::new()),
            Node::Scalar { value, .. } => Ok(value.clone()),
            _ => bail!("yaml: unmarshal errors: cannot unmarshal {} into string", self.kind()),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Node::Scalar { .. } => "!!str",
            Node::Seq(_) => "!!seq",
            Node::Map(_) => "!!map",
        }
    }

    /// A map with string keys and values, rejecting duplicate keys; in key order.
    pub fn as_string_map(&self) -> Result<Vec<(String, String)>> {
        let mut map = BTreeMap::new();
        if !self.is_null() {
            self.merge_string_map(&mut map)?;
        }
        Ok(map.into_iter().collect())
    }

    /// Adds the entries of a map to `dst`. yaml.v2 decodes into the map which is there, and in
    /// strict mode a key set twice, also by a merge key, is an error.
    pub fn merge_string_map(&self, dst: &mut BTreeMap<String, String>) -> Result<()> {
        let Node::Map(entries) = self else {
            bail!("yaml: unmarshal errors: cannot unmarshal {} into map[string]string", self.kind());
        };
        let mut pairs: Vec<&(Node, Node)> = Vec::new();
        for pair in entries {
            if pair.0.is_merge_key() {
                pairs.extend(pair.1.merged_maps()?.into_iter().flatten());
            } else {
                pairs.push(pair);
            }
        }
        for (k, v) in pairs {
            let key = k.as_string()?;
            if dst.insert(key.clone(), v.as_string()?).is_some() {
                bail!("yaml: unmarshal errors: key {key:?} already set in map");
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Builder {
    /// Open collections: the anchor, whether it is a map, and the items.
    stack: Vec<(usize, bool, Vec<Node>)>,
    anchors: std::collections::HashMap<usize, Node>,
    root: Option<Node>,
    /// The number of nodes copied by aliases, to stop expansion bombs.
    aliased: usize,
    error: Option<&'static str>,
}

fn count(n: &Node) -> usize {
    match n {
        Node::Scalar { .. } => 1,
        Node::Seq(s) => 1 + s.iter().map(count).sum::<usize>(),
        Node::Map(m) => 1 + m.iter().map(|(k, v)| count(k) + count(v)).sum::<usize>(),
    }
}

impl Builder {
    fn push(&mut self, node: Node, anchor: usize) {
        if anchor > 0 {
            self.anchors.insert(anchor, node.clone());
        }
        match self.stack.last_mut() {
            Some((_, _, items)) => items.push(node),
            None => {
                self.root.get_or_insert(node);
            }
        }
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, ev: Event, _: Marker) {
        match ev {
            Event::Scalar(value, style, anchor, tag) => {
                let plain = style == TScalarStyle::Plain
                    && tag.is_none_or(|t| t.handle == "tag:yaml.org,2002:" && t.suffix == "merge");
                self.push(Node::Scalar { value, plain }, anchor);
            }
            Event::SequenceStart(anchor, _) => self.stack.push((anchor, false, Vec::new())),
            Event::MappingStart(anchor, _) => self.stack.push((anchor, true, Vec::new())),
            Event::SequenceEnd | Event::MappingEnd => {
                let Some((anchor, is_map, items)) = self.stack.pop() else { return };
                let node = if is_map {
                    let mut it = items.into_iter();
                    Node::Map(std::iter::from_fn(|| Some((it.next()?, it.next()?))).collect())
                } else {
                    Node::Seq(items)
                };
                self.push(node, anchor);
            }
            Event::Alias(anchor) => match self.anchors.get(&anchor) {
                Some(n) => {
                    self.aliased += count(n);
                    if self.aliased > 100_000 {
                        self.error = Some("yaml: document contains excessive aliasing");
                        return;
                    }
                    let n = n.clone();
                    self.push(n, 0);
                }
                None => self.error = Some("yaml: unknown anchor referenced"),
            },
            _ => {}
        }
    }
}

/// Parses the first document of `data`; an empty document is null.
pub(crate) fn parse(data: &[u8]) -> Result<Node> {
    let s = std::str::from_utf8(data).map_err(|_| anyhow!("yaml: invalid UTF-8"))?;
    let mut builder = Builder::default();
    Parser::new_from_str(s).load(&mut builder, false).map_err(|e| anyhow!("yaml: {e}"))?;
    if let Some(e) = builder.error {
        bail!(e);
    }
    Ok(builder.root.unwrap_or(Node::Scalar { value: String::new(), plain: true }))
}

fn plain_allowed(s: &str, flow: bool) -> bool {
    let Some(first) = s.chars().next() else { return false };
    if "#,[]{}&*!|>'\"%@`".contains(first) || s.starts_with(' ') || s.ends_with(' ') || s.ends_with(':') {
        return false;
    }
    if matches!(first, '-' | '?' | ':') && s[1..].chars().next().is_none_or(|c| c == ' ') {
        return false;
    }
    if s.contains(": ") || s.contains(" #") || s.starts_with("---") || s.starts_with("...") {
        return false;
    }
    !(flow && s.contains([',', '?', '[', ']', '{', '}', ':']))
}

/// Formats a Go string as yaml.v2 marshals it; `flow` is set inside `[...]`.
pub(crate) fn scalar(s: &str, flow: bool) -> String {
    let printable = s.chars().all(|c| !c.is_control() && c != '\u{feff}');
    if printable && resolve_plain(s) == Resolved::Str(s) {
        if plain_allowed(s, flow) {
            return s.to_owned();
        }
        return format!("'{}'", s.replace('\'', "''"));
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x100 && c.is_control() => {
                let _ = write!(out, "\\x{:02X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
