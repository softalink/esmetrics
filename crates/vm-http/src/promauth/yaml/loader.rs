//! Builds the [`Yaml`] tree from parser events, keeping the source text of plain scalars,
//! which `YamlLoader` replaces with the parsed number or boolean.
use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use yaml_rust2::Yaml;
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser, Tag};
use yaml_rust2::scanner::{Marker, TScalarStyle};
use yaml_rust2::yaml::Hash;

/// Collections which may be open at once; deeper documents are refused.
const MAX_DEPTH: usize = 100;
/// Nodes which aliases may copy in total, against "billion laughs" documents.
const MAX_ALIASED_NODES: usize = 100_000;

enum Frame {
    Seq(Vec<Yaml>),
    /// The entries and the key waiting for its value.
    Map(Hash, Option<Yaml>),
}

#[derive(Default)]
struct Builder {
    /// Open collections with their anchor ids.
    stack: Vec<(Frame, usize)>,
    anchors: HashMap<usize, (Yaml, usize)>,
    aliased: usize,
    docs: Vec<Yaml>,
    root: Option<Yaml>,
    error: Option<String>,
    /// Whether equal keys of a mapping are an error. Otherwise the last one wins.
    is_strict: bool,
}

fn size(node: &Yaml) -> usize {
    match node {
        Yaml::Array(items) => 1 + items.iter().map(size).sum::<usize>(),
        Yaml::Hash(map) => 1 + map.iter().map(|(k, v)| size(k) + size(v)).sum::<usize>(),
        _ => 1,
    }
}

fn scalar(value: String, style: TScalarStyle, tag: Option<&Tag>) -> Yaml {
    let tag = tag.filter(|t| t.handle == "tag:yaml.org,2002:").map(|t| t.suffix.as_str());
    match tag {
        Some("str") => Yaml::String(value),
        Some("null") => Yaml::Null,
        None if style != TScalarStyle::Plain => Yaml::String(value),
        None if matches!(value.as_str(), "" | "~" | "null" | "Null" | "NULL") => Yaml::Null,
        _ => Yaml::Real(value),
    }
}

impl Builder {
    fn insert(&mut self, node: Yaml, anchor: usize) -> Result<(), String> {
        if anchor > 0 {
            self.anchors.insert(anchor, (node.clone(), size(&node)));
        }
        match self.stack.last_mut() {
            None => self.root = Some(node),
            Some((Frame::Seq(items), _)) => items.push(node),
            Some((Frame::Map(map, key), _)) => match key.take() {
                None => *key = Some(node),
                Some(k) => {
                    if self.is_strict && map.contains_key(&k) {
                        let name = k.as_str().or(match &k {
                            Yaml::Real(s) => Some(s),
                            _ => None,
                        });
                        return Err(format!("mapping key {:?} already defined", name.unwrap_or("")));
                    }
                    map.insert(k, node);
                }
            },
        }
        Ok(())
    }

    fn open(&mut self, frame: Frame, anchor: usize) -> Result<(), String> {
        if self.stack.len() >= MAX_DEPTH {
            return Err("exceeded max depth".to_owned());
        }
        self.stack.push((frame, anchor));
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<(), String> {
        match event {
            Event::Scalar(value, style, anchor, tag) => self.insert(scalar(value, style, tag.as_ref()), anchor),
            Event::SequenceStart(anchor, _) => self.open(Frame::Seq(Vec::new()), anchor),
            Event::MappingStart(anchor, _) => self.open(Frame::Map(Hash::new(), None), anchor),
            Event::SequenceEnd | Event::MappingEnd => match self.stack.pop() {
                Some((Frame::Seq(items), anchor)) => self.insert(Yaml::Array(items), anchor),
                Some((Frame::Map(map, _), anchor)) => self.insert(Yaml::Hash(map), anchor),
                None => Err("unbalanced document".to_owned()),
            },
            Event::Alias(id) => {
                let Some((node, nodes)) = self.anchors.get(&id) else { return Err("unknown anchor".to_owned()) };
                self.aliased += nodes;
                if self.aliased > MAX_ALIASED_NODES {
                    return Err("document contains excessive aliasing".to_owned());
                }
                let node = node.clone();
                self.insert(node, 0)
            }
            Event::DocumentEnd => {
                self.docs.push(self.root.take().unwrap_or(Yaml::Null));
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, event: Event, _: Marker) {
        if self.error.is_none() {
            self.error = self.event(event).err();
        }
    }
}

/// All the documents of `data`.
pub(super) fn load(data: &str, is_strict: bool) -> Result<Vec<Yaml>> {
    let mut builder = Builder { is_strict, ..Builder::default() };
    Parser::new_from_str(data).load(&mut builder, true).map_err(|e| anyhow!("yaml: {e}"))?;
    if let Some(e) = builder.error {
        bail!("yaml: {e}");
    }
    Ok(builder.docs)
}
