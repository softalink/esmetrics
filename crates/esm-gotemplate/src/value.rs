//! The values which templates work with. They stand for the Go values which vmalert passes to its templates or which the
//! functions return.
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::time::{Duration, Location, MONTHS, Time, WEEKDAYS};

#[derive(Clone, Debug)]
pub enum Value {
    /// Go's zero `reflect.Value`: there is no value, which prints as `<no value>`.
    Invalid,
    /// A nil `any`.
    Nil,
    Bool(bool),
    /// `int`.
    Int(i64),
    Int64(i64),
    Uint8(u8),
    Uint64(u64),
    Float(f64),
    Str(Arc<str>),
    /// `html/template.HTML`.
    Html(Arc<str>),
    Duration(Duration),
    Time(Time),
    /// 1 is January.
    Month(i64),
    /// 0 is Sunday.
    Weekday(i64),
    Location(Location),
    /// `map[string]string`.
    StrMap(Arc<BTreeMap<String, String>>),
    /// `map[string]any`.
    AnyMap(Arc<BTreeMap<String, Value>>),
    /// A slice of structs of the given type.
    List {
        elem: &'static str,
        items: Arc<[Value]>,
    },
    Struct(Arc<StructValue>),
}

/// A Go struct with its exported fields.
#[derive(Debug)]
pub struct StructValue {
    pub type_name: &'static str,
    pub fields: Vec<(&'static str, Value)>,
    /// Whether the first field is an embedded struct, whose fields are promoted.
    pub embeds_first: bool,
}

/// `reflect.Kind`, with the sizes of numbers merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Invalid,
    Interface,
    Bool,
    Int,
    Uint,
    Float,
    String,
    Struct,
    Map,
    Slice,
    Pointer,
}

impl StructValue {
    pub(crate) fn field(&self, name: &str) -> Option<&Value> {
        let own = self.fields.iter().find(|(n, _)| *n == name).map(|(_, v)| v);
        own.or_else(|| match self.fields.first() {
            Some((_, Value::Struct(s))) if self.embeds_first => s.field(name),
            _ => None,
        })
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.into())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s.into())
    }
}

impl Value {
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Value::Invalid => Kind::Invalid,
            Value::Nil => Kind::Interface,
            Value::Bool(_) => Kind::Bool,
            Value::Int(_) | Value::Int64(_) | Value::Duration(_) | Value::Month(_) | Value::Weekday(_) => Kind::Int,
            Value::Uint8(_) | Value::Uint64(_) => Kind::Uint,
            Value::Float(_) => Kind::Float,
            Value::Str(_) | Value::Html(_) => Kind::String,
            Value::Time(_) | Value::Struct(_) => Kind::Struct,
            Value::Location(_) => Kind::Pointer,
            Value::StrMap(_) | Value::AnyMap(_) => Kind::Map,
            Value::List { .. } => Kind::Slice,
        }
    }

    /// The name of the Go type.
    pub fn type_name(&self) -> String {
        match self {
            Value::Invalid => "<nil>",
            Value::Nil => "interface {}",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Int64(_) => "int64",
            Value::Uint8(_) => "uint8",
            Value::Uint64(_) => "uint64",
            Value::Float(_) => "float64",
            Value::Str(_) => "string",
            Value::Html(_) => "template.HTML",
            Value::Duration(_) => "time.Duration",
            Value::Time(_) => "time.Time",
            Value::Month(_) => "time.Month",
            Value::Weekday(_) => "time.Weekday",
            Value::Location(_) => "*time.Location",
            Value::StrMap(_) => "map[string]string",
            Value::AnyMap(_) => "map[string]interface {}",
            Value::List { elem, .. } => return format!("[]{elem}"),
            Value::Struct(s) => s.type_name,
        }
        .to_owned()
    }

    /// The value of a signed integer of any type.
    pub(crate) fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) | Value::Int64(n) | Value::Month(n) | Value::Weekday(n) => Some(*n),
            Value::Duration(d) => Some(d.0),
            _ => None,
        }
    }

    pub(crate) fn as_uint(&self) -> Option<u64> {
        match self {
            Value::Uint8(n) => Some(u64::from(*n)),
            Value::Uint64(n) => Some(*n),
            _ => None,
        }
    }

    /// The text of a string of any type.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Html(s) => Some(s),
            _ => None,
        }
    }

    /// The result of the `String` method, if the type has one.
    pub(crate) fn stringer(&self) -> Option<String> {
        let name = |names: &[&str], n: i64, first: i64, kind: &str| {
            let name = usize::try_from(n.wrapping_sub(first)).ok().and_then(|i| names.get(i));
            name.map_or_else(|| format!("%!{kind}({n})"), |s| (*s).to_owned())
        };
        Some(match self {
            Value::Duration(d) => d.to_string(),
            Value::Time(t) => t.to_string(),
            Value::Month(n) => name(&MONTHS, *n, 1, "Month"),
            Value::Weekday(n) => name(&WEEKDAYS, *n, 0, "Weekday"),
            Value::Location(l) => l.name().to_owned(),
            _ => return None,
        })
    }

    /// The number of elements or bytes.
    pub(crate) fn len(&self) -> Option<usize> {
        Some(match self {
            Value::Str(s) | Value::Html(s) => s.len(),
            Value::StrMap(m) => m.len(),
            Value::AnyMap(m) => m.len(),
            Value::List { items, .. } => items.len(),
            _ => return None,
        })
    }

    /// `isTrue`: whether the value isn't the zero value of its type.
    pub(crate) fn is_true(&self) -> bool {
        match self {
            Value::Invalid | Value::Nil => false,
            Value::Bool(b) => *b,
            Value::Float(f) => *f != 0.0,
            Value::Time(_) | Value::Struct(_) | Value::Location(_) => true,
            _ => {
                let number = self.as_int().map(|n| n != 0).or_else(|| self.as_uint().map(|n| n != 0));
                number.unwrap_or_else(|| self.len().is_some_and(|n| n > 0))
            }
        }
    }

    /// Unwraps an interface: a nil one holds no value.
    pub(crate) fn unwrap_interface(self) -> Value {
        if matches!(self, Value::Nil) { Value::Invalid } else { self }
    }
}
