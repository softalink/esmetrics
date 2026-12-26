//! Command-line flags with Go `flag` syntax. Flags are declared next to the code that uses them.
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

/// A value that can be parsed from a flag string.
pub trait FlagValue: Clone + Send + Sync + 'static {
    /// Whether `-name` without a value means `-name=true`.
    const IS_BOOL: bool = false;
    fn parse(s: &str) -> Result<Self, String>;
}

impl FlagValue for bool {
    const IS_BOOL: bool = true;
    fn parse(s: &str) -> Result<Self, String> {
        match s {
            "1" | "t" | "T" | "true" | "TRUE" | "True" => Ok(true),
            "0" | "f" | "F" | "false" | "FALSE" | "False" => Ok(false),
            _ => Err("parse error".into()),
        }
    }
}

macro_rules! from_str_flag {
    ($($t:ty),*) => { $(impl FlagValue for $t {
        fn parse(s: &str) -> Result<Self, String> { s.parse().map_err(|_| "parse error".to_owned()) }
    })* };
}
from_str_flag!(i64, u64, usize, f64, String);

impl FlagValue for Duration {
    /// Parses Go durations such as `1h15m30.5s` or `300ms`.
    fn parse(s: &str) -> Result<Self, String> {
        if s == "0" {
            return Ok(Self::ZERO);
        }
        let (mut rest, mut secs) = (s, 0.0);
        while !rest.is_empty() {
            let num = rest.find(|c: char| !c.is_ascii_digit() && c != '.').ok_or("missing unit in duration")?;
            let value: f64 = rest[..num].parse().map_err(|_| "invalid duration")?;
            rest = &rest[num..];
            let end = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
            secs += value
                * match &rest[..end] {
                    "ns" => 1e-9,
                    "us" | "µs" => 1e-6,
                    "ms" => 1e-3,
                    "s" => 1.0,
                    "m" => 60.0,
                    "h" => 3600.0,
                    _ => return Err("unknown unit in duration".into()),
                };
            rest = &rest[end..];
        }
        if s.is_empty() { Err("invalid duration".into()) } else { Ok(Self::from_secs_f64(secs)) }
    }
}

/// A command-line flag. Declare it with [`flag!`](crate::flag).
pub struct Flag<T: FlagValue> {
    pub name: &'static str,
    pub description: &'static str,
    default: fn() -> T,
    value: OnceLock<T>,
}

impl<T: FlagValue> Flag<T> {
    pub const fn new(name: &'static str, default: fn() -> T, description: &'static str) -> Self {
        Self { name, description, default, value: OnceLock::new() }
    }

    /// Returns the flag value; the default if the flag wasn't set by [`parse_args`].
    pub fn get(&self) -> &T {
        self.value.get_or_init(self.default)
    }
}

/// Type-erased view of a flag, used for parsing and for `/flags`.
pub trait AnyFlag: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn is_bool(&self) -> bool;
    fn set(&self, s: &str) -> Result<(), String>;
}

impl<T: FlagValue> AnyFlag for Flag<T> {
    fn name(&self) -> &'static str {
        self.name
    }
    fn description(&self) -> &'static str {
        self.description
    }
    fn is_bool(&self) -> bool {
        T::IS_BOOL
    }
    fn set(&self, s: &str) -> Result<(), String> {
        self.value.set(T::parse(s)?).map_err(|_| "the flag is already set or was read before parsing".into())
    }
}

/// Registration record collected by `inventory`.
pub struct Registration(pub &'static dyn AnyFlag);
inventory::collect!(Registration);

/// Declares a flag: `flag!(pub RETENTION: String, "retentionPeriod", "1M".into(), "Data retention");`
#[macro_export]
macro_rules! flag {
    ($(#[$meta:meta])* $vis:vis $ident:ident: $ty:ty, $name:expr, $default:expr, $desc:expr) => {
        $(#[$meta])* $vis static $ident: $crate::flagutil::Flag<$ty> =
            $crate::flagutil::Flag::new($name, || $default, $desc);
        $crate::inventory::submit! { $crate::flagutil::Registration(&$ident) }
    };
}

/// Parses `-name=value`, `-name value`, `-bool` and their `--` forms. Returns the positional arguments.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Vec<String>, String> {
    let flags: BTreeMap<&str, &dyn AnyFlag> =
        inventory::iter::<Registration>.into_iter().map(|r| (r.0.name(), r.0)).collect();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let body = match arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
            Some("") if arg == "--" => return Ok(args.collect()),
            Some(body) if !body.is_empty() => body,
            _ => return Ok(std::iter::once(arg).chain(args).collect()),
        };
        let (name, value) = body.split_once('=').map_or((body, None), |(n, v)| (n, Some(v.to_owned())));
        let flag = flags.get(name).ok_or_else(|| format!("flag provided but not defined: -{name}"))?;
        let value = match value {
            Some(v) => v,
            None if flag.is_bool() => "true".to_owned(),
            None => args.next().ok_or_else(|| format!("flag needs an argument: -{name}"))?,
        };
        flag.set(&value).map_err(|e| format!("invalid value {value:?} for flag -{name}: {e}"))?;
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    flag!(TEST_BOOL: bool, "testBool", false, "bool flag");
    flag!(TEST_DUR: Duration, "testDuration", Duration::from_secs(5), "duration flag");
    flag!(TEST_STR: String, "testString", "abc".into(), "string flag");

    #[test]
    fn parses_go_style_flags() {
        let args = ["-testBool", "--testDuration=1h1.5s", "rest"].map(String::from);
        assert_eq!(parse_args(args).unwrap(), ["rest"]);
        assert!(*TEST_BOOL.get());
        assert_eq!(*TEST_DUR.get(), Duration::from_millis(3_601_500));
        assert_eq!(TEST_STR.get(), "abc");
        assert!(parse_args(["-nope".to_owned()]).unwrap_err().contains("not defined"));
    }
}
