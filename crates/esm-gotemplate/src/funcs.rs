//! `text/template/funcs.go`: the types of functions and the predefined ones.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use esm_util::regexutil::syntax;

use crate::Result;
use crate::fmt::{sprint, sprintf, sprintln};
use crate::value::{Kind, Value};

/// The type of an argument.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ArgType {
    /// `any`.
    Any,
    /// `reflect.Value`, which tells missing values from nil.
    Raw,
    String,
    Float,
    Int,
    Duration,
    /// Any other type by its name.
    Named(&'static str),
}

impl ArgType {
    pub(crate) fn name(self) -> &'static str {
        match self {
            ArgType::Any => "interface {}",
            ArgType::Raw => "reflect.Value",
            ArgType::String => "string",
            ArgType::Float => "float64",
            ArgType::Int => "int",
            ArgType::Duration => "time.Duration",
            ArgType::Named(name) => name,
        }
    }

    /// The nil value of the type, if there is one.
    pub(crate) fn nil(self) -> Option<Value> {
        match self {
            ArgType::Any => Some(Value::Nil),
            ArgType::Raw => Some(Value::Invalid),
            ArgType::Named(name) => {
                let elem = name.strip_prefix("[]");
                elem.map(|elem| Value::List { elem, items: Arc::new([]) })
                    .or_else(|| name.starts_with('*').then_some(Value::Nil))
            }
            _ => None,
        }
    }
}

type Call = dyn Fn(&[Value]) -> Result<Value> + Send + Sync;

/// A function for templates. It gets the arguments with the types of its parameters.
#[derive(Clone)]
pub struct Func {
    pub(crate) params: Vec<ArgType>,
    /// Whether the last parameter takes any number of arguments.
    pub(crate) is_variadic: bool,
    /// Why Go can't call the function, though it exists.
    pub(crate) unusable: Option<String>,
    pub(crate) call: Arc<Call>,
}

impl Func {
    pub fn new(params: &[ArgType], call: impl Fn(&[Value]) -> Result<Value> + Send + Sync + 'static) -> Func {
        Func { params: params.to_vec(), is_variadic: false, unusable: None, call: Arc::new(call) }
    }

    /// The last parameter takes any number of arguments.
    pub fn variadic(params: &[ArgType], call: impl Fn(&[Value]) -> Result<Value> + Send + Sync + 'static) -> Func {
        Func { is_variadic: true, ..Func::new(params, call) }
    }

    /// A function of a string.
    pub fn of_string(f: impl Fn(&str) -> String + Send + Sync + 'static) -> Func {
        Func::new(&[ArgType::String], move |args| Ok(f(args[0].as_str().unwrap_or_default()).into()))
    }

    /// Calls the function outside of a template.
    pub fn call(&self, args: &[Value]) -> Result<Value> {
        (self.call)(args)
    }
}

pub type FuncMap = HashMap<&'static str, Func>;

pub(crate) fn builtins() -> &'static FuncMap {
    static BUILTINS: LazyLock<FuncMap> = LazyLock::new(|| {
        use ArgType::{Any, Raw, String as Str};
        let escape = |f: fn(&str) -> String| Func::variadic(&[Any], move |args| Ok(f(&join_args(args)).into()));
        let compare = |f: fn(&Value, &Value) -> Result<bool>| {
            Func::new(&[Raw, Raw], move |args| Ok(Value::Bool(f(&args[0], &args[1])?)))
        };
        // The executor evaluates `and` and `or`, as they don't need all their arguments.
        let special = || Func::variadic(&[Raw, Raw], |_| Err("unreachable".to_owned()));
        HashMap::from([
            ("and", special()),
            ("or", special()),
            // There are no functions as values, so there is nothing to call.
            ("call", Func::variadic(&[Raw, Raw], |_| Err("call of nil".to_owned()))),
            ("html", escape(html_escape)),
            ("js", escape(js_escape)),
            ("urlquery", escape(query_escape)),
            ("index", Func::variadic(&[Raw, Raw], |args| index(args[0].clone(), &args[1..]))),
            ("slice", Func::variadic(&[Raw, Raw], |args| slice(&args[0], &args[1..]))),
            ("len", Func::new(&[Raw], |args| length(&args[0]))),
            ("not", Func::new(&[Raw], |args| Ok(Value::Bool(!args[0].is_true())))),
            ("print", Func::variadic(&[Any], |args| Ok(sprint(args).into()))),
            ("println", Func::variadic(&[Any], |args| Ok(sprintln(args).into()))),
            (
                "printf",
                Func::variadic(
                    &[Str, Any],
                    |args| Ok(sprintf(args[0].as_str().unwrap_or_default(), &args[1..]).into()),
                ),
            ),
            ("eq", Func::variadic(&[Raw, Raw], |args| Ok(Value::Bool(eq(&args[0], &args[1..])?)))),
            ("ne", compare(|a, b| Ok(!eq_one(a, b)?))),
            ("lt", compare(lt)),
            ("le", compare(le)),
            ("gt", compare(|a, b| Ok(!le(a, b)?))),
            ("ge", compare(|a, b| Ok(!lt(a, b)?))),
        ])
    });
    &BUILTINS
}

/// `evalArgs`.
fn join_args(args: &[Value]) -> String {
    let shown: Vec<Value> = args
        .iter()
        .map(|v| if matches!(v, Value::Nil | Value::Invalid) { "<no value>".into() } else { v.clone() })
        .collect();
    sprint(&shown)
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// `unicode.IsPrint` for characters which aren't ASCII.
fn is_print(c: char) -> bool {
    static PRINT: LazyLock<Vec<u32>> = LazyLock::new(|| {
        syntax::parse(r"[\p{L}\p{M}\p{N}\p{P}\p{S}]", syntax::flags::PERL).map(|re| re.rune).unwrap_or_default()
    });
    let r = u32::from(c);
    PRINT.as_chunks::<2>().0.iter().any(|[lo, hi]| (*lo..=*hi).contains(&r))
}

fn js_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str(r"\\"),
            '\'' => out.push_str(r"\'"),
            '"' => out.push_str("\\\""),
            '<' => out.push_str(r"\u003C"),
            '>' => out.push_str(r"\u003E"),
            '&' => out.push_str(r"\u0026"),
            '=' => out.push_str(r"\u003D"),
            ' '..='\x7f' => out.push(c),
            c if c >= '\u{80}' && is_print(c) => out.push(c),
            c => out.push_str(&format!("\\u{:04X}", u32::from(c))),
        }
    }
    out
}

/// `url.QueryEscape`.
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b'-' | b'_' | b'.' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => out.push(char::from(b)),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `indexArg`: an index up to `cap`.
fn index_arg(index: &Value, cap: usize) -> Result<usize> {
    let x = match index.kind() {
        Kind::Invalid | Kind::Interface => return Err("cannot index slice/array with nil".to_owned()),
        Kind::Int => index.as_int(),
        Kind::Uint => index.as_uint().map(|n| n as i64),
        _ => None,
    };
    let x = x.ok_or_else(|| format!("cannot index slice/array with type {}", index.type_name()))?;
    usize::try_from(x).ok().filter(|x| *x <= cap).ok_or_else(|| format!("index out of range: {x}"))
}

/// The key of a map, whose type must be `string`.
fn map_key(index: &Value) -> Result<&str> {
    match index {
        Value::Str(s) => Ok(s),
        Value::Nil | Value::Invalid => Err("value is nil; should be of type string".to_owned()),
        _ => Err(format!("value has type {}; should be string", index.type_name())),
    }
}

fn index(item: Value, indexes: &[Value]) -> Result<Value> {
    if matches!(item, Value::Nil | Value::Invalid) {
        return Err("index of untyped nil".to_owned());
    }
    indexes.iter().try_fold(item, |item, index| match &item {
        Value::Nil | Value::Invalid => Err("index of nil pointer".to_owned()),
        Value::Str(s) | Value::Html(s) => {
            let b = s.as_bytes().get(index_arg(index, s.len())?);
            b.map(|b| Value::Uint8(*b)).ok_or_else(|| "reflect: string index out of range".to_owned())
        }
        Value::List { items, .. } => {
            let v = items.get(index_arg(index, items.len())?);
            v.cloned().ok_or_else(|| "reflect: slice index out of range".to_owned())
        }
        Value::StrMap(m) => Ok(m.get(map_key(index)?).map_or("", String::as_str).into()),
        Value::AnyMap(m) => Ok(m.get(map_key(index)?).cloned().unwrap_or(Value::Nil)),
        _ => Err(format!("can't index item of type {}", item.type_name())),
    })
}

fn slice(item: &Value, indexes: &[Value]) -> Result<Value> {
    if matches!(item, Value::Nil | Value::Invalid) {
        return Err("slice of untyped nil".to_owned());
    }
    if indexes.len() > 3 {
        return Err(format!("too many slice indexes: {}", indexes.len()));
    }
    let len = match (item.kind(), item.len()) {
        (Kind::String, Some(_)) if indexes.len() == 3 => return Err("cannot 3-index slice a string".to_owned()),
        (Kind::String | Kind::Slice, Some(len)) => len,
        _ => return Err(format!("can't slice item of type {}", item.type_name())),
    };
    let mut idx = [0, len, len];
    for (dst, index) in idx.iter_mut().zip(indexes) {
        *dst = index_arg(index, len)?;
    }
    let [from, to, cap] = idx;
    if from > to {
        return Err(format!("invalid slice index: {from} > {to}"));
    }
    if to > cap {
        return Err(format!("invalid slice index: {to} > {cap}"));
    }
    let text = |s: &str| String::from_utf8_lossy(&s.as_bytes()[from..to]).into_owned();
    Ok(match item {
        Value::List { elem, items } => Value::List { elem, items: items[from..to].into() },
        Value::Html(s) => Value::Html(text(s).into()),
        _ => text(item.as_str().unwrap_or_default()).into(),
    })
}

fn length(item: &Value) -> Result<Value> {
    match (item, item.len()) {
        (_, Some(n)) => Ok(Value::Int(n as i64)),
        (Value::Nil, _) => Err("len of nil pointer".to_owned()),
        // Go calls `Type` of a zero `reflect.Value`, which panics.
        (Value::Invalid, _) => Err("reflect: call of reflect.Value.Type on zero Value".to_owned()),
        _ => Err(format!("len of type {}", item.type_name())),
    }
}

fn incompatible<T>(a: &Value, b: &Value) -> Result<T> {
    Err(format!("incompatible types for comparison: {} and {}", a.type_name(), b.type_name()))
}

fn is_basic(v: &Value) -> bool {
    matches!(v.kind(), Kind::Bool | Kind::Int | Kind::Uint | Kind::Float | Kind::String)
}

/// Whether `a` equals one of the others.
fn eq(a: &Value, others: &[Value]) -> Result<bool> {
    if others.is_empty() {
        return Err("missing argument for comparison".to_owned());
    }
    for b in others {
        if eq_one(a, b)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn eq_one(a: &Value, b: &Value) -> Result<bool> {
    let is_nil = |v: &Value| matches!(v, Value::Nil | Value::Invalid);
    if is_nil(a) || is_nil(b) {
        // Maps and slices can be nil in Go, but they aren't here.
        return Ok(is_nil(a) && is_nil(b));
    }
    match (a.kind(), b.kind()) {
        (Kind::Int, Kind::Int) => return Ok(a.as_int() == b.as_int()),
        (Kind::Uint, Kind::Uint) => return Ok(a.as_uint() == b.as_uint()),
        (Kind::Int, Kind::Uint) => return Ok(a.as_int().and_then(|n| u64::try_from(n).ok()) == b.as_uint()),
        (Kind::Uint, Kind::Int) => return Ok(b.as_int().and_then(|n| u64::try_from(n).ok()) == a.as_uint()),
        (Kind::String, Kind::String) => return Ok(a.as_str() == b.as_str()),
        _ => {}
    }
    match (a, b) {
        (Value::Bool(a), Value::Bool(b)) => return Ok(a == b),
        (Value::Float(a), Value::Float(b)) => return Ok(a == b),
        (Value::Time(x), Value::Time(y)) => return Ok(x == y && x.location() == y.location()),
        (Value::Location(a), Value::Location(b)) => return Ok(a == b),
        _ if is_basic(a) || is_basic(b) => return incompatible(a, b),
        (_, Value::Time(_) | Value::Location(_)) if a.kind() == b.kind() => return Ok(false),
        _ => {}
    }
    let shown = |format: &str, v: &Value| sprintf(format, std::slice::from_ref(v));
    if a.kind() == b.kind() {
        return Err(format!("non-comparable type {}: {}", shown("%s", b), b.type_name()));
    }
    Err(format!("non-comparable types {}: {}, {}: {}", shown("%v", a), a.type_name(), b.type_name(), shown("%v", b)))
}

fn lt(a: &Value, b: &Value) -> Result<bool> {
    let bad_type = || Err("invalid type for comparison".to_owned());
    if !is_basic(a) || !is_basic(b) {
        return bad_type();
    }
    Ok(match (a.kind(), b.kind()) {
        (Kind::Int, Kind::Int) => a.as_int() < b.as_int(),
        (Kind::Uint, Kind::Uint) => a.as_uint() < b.as_uint(),
        (Kind::String, Kind::String) => a.as_str() < b.as_str(),
        (Kind::Int, Kind::Uint) => a.as_int().map(i128::from) < b.as_uint().map(i128::from),
        (Kind::Uint, Kind::Int) => a.as_uint().map(i128::from) < b.as_int().map(i128::from),
        _ => match (a, b) {
            (Value::Float(a), Value::Float(b)) => a < b,
            (Value::Bool(_), Value::Bool(_)) => return bad_type(),
            _ => return incompatible(a, b),
        },
    })
}

fn le(a: &Value, b: &Value) -> Result<bool> {
    Ok(lt(a, b)? || eq_one(a, b)?)
}
