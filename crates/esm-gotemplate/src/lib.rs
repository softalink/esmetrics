//! Go's `text/template` as far as vmalert uses it, together with the parts of Go's `fmt` and
//! `time` which are visible to templates.
//!
//! Left out are complex numbers, hexadecimal floats, custom delimiters, channels, and functions as values.
//! Expressions and templates may be nested less deeply than in Go, since both recurse.
mod exec;
pub mod fmt;
mod funcs;
mod methods;
mod parse;
mod template;
#[cfg(test)]
mod tests;
pub mod time;
mod value;

pub use funcs::{ArgType, Func, FuncMap};
pub use template::Template;
pub use value::{StructValue, Value};

/// Errors are the texts of Go, with the wrapped errors included.
pub type Result<T> = std::result::Result<T, String>;
