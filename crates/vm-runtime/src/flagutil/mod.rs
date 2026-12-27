//! Command-line flags with Go `flag` syntax, and the value types of `lib/flagutil`.
//! Flags are declared next to the code that uses them.
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::{Mutex, RwLock};

mod array;
mod bytes;
mod dict;
mod duration;
mod password;
mod secret;
mod usage;
mod value;

pub use array::{ArrayBool, ArrayBytes, ArrayDuration, ArrayInt, ArrayString};
pub use bytes::{Bytes, parse_bytes};
pub use dict::{DictInt, parse_json_map};
pub use duration::{ExtendedDuration, RetentionDuration};
pub use password::Password;
pub use secret::{is_secret_flag, redact_args, register_secret_flag, shown_flag_value, unregister_all_secret_flags};
pub use usage::{has_help_flag, print_defaults, usage, write_flags};
pub use value::FlagValue;

/// A command-line flag. Declare it with [`flag!`](crate::flag).
pub struct Flag<T: FlagValue> {
    pub name: &'static str,
    pub description: &'static str,
    default: fn() -> T,
    /// Explains a default calculated at runtime, such as `2x CPU cores`.
    default_hint: &'static str,
    value: OnceLock<T>,
    pending: Mutex<Option<T>>,
    is_set: AtomicBool,
}

impl<T: FlagValue> Flag<T> {
    pub const fn new(name: &'static str, default: fn() -> T, description: &'static str) -> Self {
        Self {
            name,
            description,
            default,
            default_hint: "",
            value: OnceLock::new(),
            pending: Mutex::new(None),
            is_set: AtomicBool::new(false),
        }
    }

    /// `NewIntWithDynamicDefault`: makes `-help` show `<default> = <hint>`.
    pub const fn with_default_hint(mut self, hint: &'static str) -> Self {
        self.default_hint = hint;
        self
    }

    /// Returns the flag value; the default if the flag wasn't set by [`parse_args`].
    pub fn get(&self) -> &T {
        self.value.get_or_init(|| self.pending.lock().take().unwrap_or_else(self.default))
    }
}

/// Type-erased view of a flag, used for parsing, `/flags`, `/metrics` and usage.
pub trait AnyFlag: Send + Sync {
    fn name(&self) -> &'static str;
    /// The description together with the notes added by the value type.
    fn usage(&self) -> String;
    fn is_bool(&self) -> bool;
    /// Applies one occurrence of the flag. Fails once the value has been read.
    fn set(&self, s: &str) -> Result<(), String>;
    /// Whether the flag was set explicitly.
    fn is_set(&self) -> bool;
    /// The current value as Go's `flag.Value.String` renders it.
    fn value_string(&self) -> String;
    /// The type shown by `-help`; empty for booleans.
    fn type_name(&self) -> &'static str;
    /// The ` (default ...)` note of `-help`; empty for zero defaults.
    fn default_note(&self) -> String;
}

impl<T: FlagValue> AnyFlag for Flag<T> {
    fn name(&self) -> &'static str {
        self.name
    }

    fn usage(&self) -> String {
        format!("{}{}", self.description, T::usage_suffix(self.name, &(self.default)(), self.default_hint))
    }

    fn is_bool(&self) -> bool {
        T::IS_BOOL
    }

    fn set(&self, s: &str) -> Result<(), String> {
        let mut pending = self.pending.lock();
        if self.value.get().is_some() {
            return Err("the flag was read before parsing".into());
        }
        let mut v = pending.take().unwrap_or_else(self.default);
        let result = v.set(s);
        *pending = Some(v);
        if result.is_ok() {
            self.is_set.store(true, Ordering::Release);
        }
        result
    }

    fn is_set(&self) -> bool {
        self.is_set.load(Ordering::Acquire)
    }

    fn value_string(&self) -> String {
        // Must not freeze the value, since this is also used before all the flags are set.
        let pending = self.pending.lock();
        match self.value.get().or(pending.as_ref()) {
            Some(v) => v.to_flag_string(),
            None => (self.default)().to_flag_string(),
        }
    }

    fn type_name(&self) -> &'static str {
        T::TYPE_NAME
    }

    fn default_note(&self) -> String {
        let s = (self.default)().to_flag_string();
        match T::ZERO_STRING {
            Some(zero) if s != zero && !self.default_hint.is_empty() => {
                format!(" (default {s} = {})", self.default_hint)
            }
            Some(zero) if s != zero && T::TYPE_NAME == "string" => format!(" (default {})", crate::gofmt::quote(&s)),
            Some(zero) if s != zero => format!(" (default {s})"),
            _ => String::new(),
        }
    }
}

/// Registration record collected by `inventory`.
pub struct Registration(pub &'static dyn AnyFlag);
inventory::collect!(Registration);

/// Declares a flag: `flag!(pub RETENTION: String, "retentionPeriod", "1M".into(), "Data retention");`
///
/// A trailing `hint = "2x CPU cores"` explains a default calculated at runtime.
#[macro_export]
macro_rules! flag {
    ($(#[$meta:meta])* $vis:vis $ident:ident: $ty:ty, $name:expr, $default:expr, $desc:expr $(, hint = $hint:expr)? $(,)?) => {
        $(#[$meta])* $vis static $ident: $crate::flagutil::Flag<$ty> =
            $crate::flagutil::Flag::new($name, || $default, $desc)$(.with_default_hint($hint))?;
        $crate::inventory::submit! { $crate::flagutil::Registration(&$ident) }
    };
}

static EXCLUDED: RwLock<fn(&str) -> bool> = RwLock::new(|_| false);

/// Hides the flags for which `is_excluded` returns true, as if they weren't declared. They keep their defaults.
///
/// A program which links a crate has all of its flags, while Go has only those of the packages it uses. Must be called
/// before the flags are parsed.
pub fn exclude_flags(is_excluded: fn(&str) -> bool) {
    *EXCLUDED.write() = is_excluded;
}

/// All the declared flags, sorted by name.
pub fn all_flags() -> BTreeMap<&'static str, &'static dyn AnyFlag> {
    let is_excluded = *EXCLUDED.read();
    let mut flags = BTreeMap::new();
    for r in inventory::iter::<Registration> {
        let name = r.0.name();
        if is_excluded(name) {
            continue;
        }
        assert!(flags.insert(name, r.0).is_none(), "flag redefined: {name}");
    }
    flags
}

/// The error returned by [`parse_args`] for `-h` and `-help`.
pub const HELP_REQUESTED: &str = "flag: help requested";

/// Parses `-name=value`, `-name value`, `-bool` and their `--` forms. Returns the positional arguments.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Vec<String>, String> {
    let flags = all_flags();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let body = match arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
            Some("") if arg == "--" => return Ok(args.collect()),
            Some(body) if !body.is_empty() => body,
            _ => return Ok(std::iter::once(arg).chain(args).collect()),
        };
        let (name, value) = body.split_once('=').map_or((body, None), |(n, v)| (n, Some(v.to_owned())));
        let Some(flag) = flags.get(name) else {
            if name == "help" || name == "h" {
                return Err(HELP_REQUESTED.to_owned());
            }
            return Err(format!("flag provided but not defined: -{name}"));
        };
        let value = match value {
            Some(v) => v,
            None if flag.is_bool() => "true".to_owned(),
            None => args.next().ok_or_else(|| format!("flag needs an argument: -{name}"))?,
        };
        flag.set(&value).map_err(|e| {
            let shown = shown_flag_value(name, &value);
            // The reason may quote the value, so it is left out for a masked one.
            let reason = if shown == value { format!(": {e}") } else { String::new() };
            let kind = if flag.is_bool() { "boolean value" } else { "value" };
            let what = if flag.is_bool() { "" } else { "flag " };
            format!("invalid {kind} {shown:?} for {what}-{name}{reason}")
        })?;
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    flag!(TEST_BOOL: bool, "testBool", false, "bool flag");
    flag!(TEST_DUR: Duration, "testDuration", Duration::from_secs(5), "duration flag");
    flag!(TEST_STR: String, "testString", "abc".into(), "string flag");
    flag!(TEST_REPEATED: i64, "testRepeated", 7, "int flag");

    #[test]
    fn parses_go_style_flags() {
        let args = ["-testBool", "--testDuration=1h1.5s", "-testRepeated=1", "-testRepeated", "2", "rest"];
        assert_eq!(parse_args(args.map(String::from)).unwrap(), ["rest"]);
        assert!(*TEST_BOOL.get());
        assert_eq!(*TEST_DUR.get(), Duration::from_millis(3_601_500));
        assert_eq!(*TEST_REPEATED.get(), 2);
        assert_eq!(TEST_STR.get(), "abc");
        assert_eq!(TEST_STR.default_note(), " (default \"abc\")");
        assert_eq!(TEST_DUR.value_string(), "1h0m1.5s");
        assert!(parse_args(["-nope".to_owned()]).unwrap_err().contains("not defined"));
        assert_eq!(parse_args(["-help".to_owned()]).unwrap_err(), HELP_REQUESTED);
        assert!(parse_args(["-testBool".to_owned()]).unwrap_err().contains("read before parsing"));
    }
}
