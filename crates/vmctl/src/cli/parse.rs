//! Parsing of flags like Go's `flag` package.
use std::collections::HashMap;
use std::time::Duration;

use vm_runtime::flagutil::FlagValue;
use vm_runtime::gofmt::quote;

use super::flag::{Flag, Kind};
use crate::gotime::Time;

#[derive(Clone, Debug)]
enum Value {
    Bool(bool),
    String(String),
    Strings(Vec<String>),
    Int(i64),
    Uint(u64),
    Float(f64),
    Duration(i64),
    Timestamp(Option<Time>),
}

struct Entry {
    value: Value,
    /// Given in the arguments or in the environment.
    is_set: bool,
}

/// The values of all the flags of a command by their names.
pub struct FlagSet(HashMap<String, Entry>);

/// `time.ParseDuration`, in nanoseconds.
pub fn parse_go_duration(s: &str) -> Result<i64, String> {
    let (sign, abs) = match s.strip_prefix('-') {
        Some(rest) if !rest.starts_with(['+', '-']) => (-1, rest),
        _ => (1, s),
    };
    // The duration flags of the other programs are never negative.
    Ok(sign * i64::try_from(Duration::parse(abs)?.as_nanos()).unwrap_or(i64::MAX))
}

fn split_items(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(',').map(|item| item.trim().to_owned())
}

fn parse_float(s: &str) -> Result<f64, String> {
    let v = f64::parse(s)?;
    let is_infinity = s.to_ascii_lowercase().contains("inf");
    if v.is_infinite() && !is_infinity { Err("value out of range".to_owned()) } else { Ok(v) }
}

impl Entry {
    fn new(flag: &Flag) -> Entry {
        // Only string flags have environment variables.
        let env = if flag.env.is_empty() { None } else { std::env::var_os(flag.env) };
        let value = match &flag.kind {
            Kind::Bool(v) => Value::Bool(*v),
            Kind::String(v) => {
                Value::String(env.as_ref().map_or_else(|| v.to_string(), |env| env.to_string_lossy().into_owned()))
            }
            Kind::Strings(v) => Value::Strings(v.iter().map(|s| (*s).to_owned()).collect()),
            Kind::Int(v) => Value::Int(*v),
            Kind::Uint(v) => Value::Uint(*v),
            Kind::Float(v) => Value::Float(*v),
            Kind::Duration(v) => Value::Duration(*v),
            Kind::Timestamp => Value::Timestamp(None),
        };
        Entry { value, is_set: env.is_some() }
    }

    fn set(&mut self, s: &str) -> Result<(), String> {
        self.value = match &mut self.value {
            Value::Bool(_) => Value::Bool(bool::parse(s)?),
            Value::String(_) => Value::String(s.to_owned()),
            Value::Strings(items) if self.is_set => {
                Value::Strings(std::mem::take(items).into_iter().chain(split_items(s)).collect())
            }
            // The first value replaces the default ones.
            Value::Strings(_) => Value::Strings(split_items(s).collect()),
            Value::Int(_) => Value::Int(i64::parse(s)?),
            Value::Uint(_) => Value::Uint(u64::parse(s)?),
            Value::Float(_) => Value::Float(parse_float(s)?),
            Value::Duration(_) => Value::Duration(parse_go_duration(s)?),
            Value::Timestamp(_) => Value::Timestamp(Some(Time::parse_rfc3339(s).map_err(|e| e.to_string())?)),
        };
        self.is_set = true;
        Ok(())
    }
}

/// Parses the flags at the start of `args`. Returns their values and the other arguments.
pub fn parse(flags: &[Flag], args: &[String]) -> Result<(FlagSet, Vec<String>), String> {
    let mut entries: HashMap<String, Entry> = HashMap::new();
    for flag in flags {
        for name in [flag.name.as_str(), flag.alias].into_iter().filter(|n| !n.is_empty()) {
            entries.insert(name.to_owned(), Entry::new(flag));
        }
    }
    let mut args = args.iter();
    while let Some(arg) = args.as_slice().first() {
        if arg.len() < 2 || !arg.starts_with('-') {
            break;
        }
        args.next();
        if arg == "--" {
            break;
        }
        let name = arg.strip_prefix("--").unwrap_or(&arg[1..]);
        if name.is_empty() || name.starts_with(['-', '=']) {
            return Err(format!("bad flag syntax: {arg}"));
        }
        let (name, value) = name.split_once('=').map_or((name, None), |(name, value)| (name, Some(value)));
        let Some(entry) = entries.get_mut(name) else {
            return Err(format!("flag provided but not defined: -{name}"));
        };
        if matches!(entry.value, Value::Bool(_)) {
            let value = value.unwrap_or("true");
            entry.set(value).map_err(|e| format!("invalid boolean value {} for -{name}: {e}", quote(value)))?;
            continue;
        }
        let Some(value) = value.or_else(|| args.next().map(String::as_str)) else {
            return Err(format!("flag needs an argument: -{name}"));
        };
        entry.set(value).map_err(|e| format!("invalid value {} for flag -{name}: {e}", quote(value)))?;
    }
    for Flag { name, alias, .. } in flags.iter().filter(|f| !f.alias.is_empty()) {
        let used = |n: &str| entries.get(n).filter(|e| e.is_set).map(|e| e.value.clone());
        let (value, unset) = match (used(name), used(alias)) {
            (Some(_), Some(_)) => return Err(format!("Cannot use two forms of the same flag: {alias} {name}")),
            (Some(value), None) => (value, *alias),
            (None, Some(value)) => (value, name.as_str()),
            (None, None) => continue,
        };
        entries.insert(unset.to_owned(), Entry { value, is_set: true });
    }
    Ok((FlagSet(entries), args.cloned().collect()))
}

/// Defines a method which returns the value of a flag, or the default value for an unknown flag.
macro_rules! getters {
    ($($name:ident -> $ty:ty { $($pattern:pat => $value:expr),+ })*) => { $(
        pub fn $name(&self, name: &str) -> $ty {
            match self.0.get(name).map(|e| &e.value) {
                $(Some($pattern) => $value,)+
                _ => Default::default(),
            }
        }
    )* };
}

impl FlagSet {
    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.0.get(name).is_some_and(|e| e.is_set)
    }

    getters! {
        string -> String { Value::String(v) => v.clone() }
        strings -> Vec<String> { Value::Strings(v) => v.clone() }
        bool -> bool { Value::Bool(v) => *v }
        int -> i64 { Value::Int(v) => *v, Value::Uint(v) => i64::try_from(*v).unwrap_or(0) }
        float -> f64 { Value::Float(v) => *v }
        duration -> i64 { Value::Duration(v) => *v }
        timestamp -> Option<Time> { Value::Timestamp(v) => *v }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The errors and the help texts are compared with Go's in `tests/cli.rs`.
    #[test]
    fn values() {
        let flags = [
            Flag::new("list", Kind::Strings(&["a", "b"]), ""),
            Flag::new("other", Kind::Strings(&[]), ""),
            Flag::new("b", Kind::Bool(true), ""),
            Flag::new("n", Kind::Int(1), ""),
            Flag::new("u", Kind::Uint(7), ""),
            Flag::string("s", "").env("VMCTL_TEST_UNSET"),
            Flag::new("t", Kind::Timestamp, ""),
        ];
        let (set, rest) = parse(&flags, &args(&[])).unwrap();
        assert_eq!((set.strings("list"), set.strings("other")), (args(&["a", "b"]), vec![]));
        assert!(set.bool("b") && !set.is_set("b") && rest.is_empty() && set.timestamp("t").is_none());

        let line = ["-list", "x, y", "--list=z", "-n", "-5", "-s", "1", "-s=", "-b=0", "-", "-n=6"];
        let (set, rest) = parse(&flags, &args(&line)).unwrap();
        assert_eq!(set.strings("list"), args(&["x", "y", "z"]));
        assert_eq!((set.int("n"), set.int("u"), set.string("s")), (-5, 7, String::new()));
        assert!(!set.bool("b") && set.is_set("b"));
        assert_eq!(rest, args(&["-", "-n=6"]));
    }
}
