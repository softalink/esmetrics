//! The definitions of flags.
use std::borrow::Cow;
use std::time::Duration;

use esm_runtime::gofmt::{format_duration, format_g, quote};

/// The type of a flag with its default value.
#[derive(Clone, Debug)]
pub enum Kind {
    Bool(bool),
    String(Cow<'static, str>),
    /// May be set multiple times; every value may have several items separated by commas.
    Strings(&'static [&'static str]),
    Int(i64),
    Uint(u64),
    Float(f64),
    /// In nanoseconds.
    Duration(i64),
    /// In the RFC 3339 format.
    Timestamp,
}

#[derive(Clone, Debug)]
pub struct Flag {
    pub name: String,
    /// Another name.
    pub alias: &'static str,
    pub usage: Cow<'static, str>,
    pub kind: Kind,
    pub is_required: bool,
    /// The environment variable with the default value.
    pub env: &'static str,
    /// Is shown instead of the default value.
    pub default_text: Option<&'static str>,
}

impl Flag {
    pub fn new(name: &str, kind: Kind, usage: impl Into<Cow<'static, str>>) -> Flag {
        Flag {
            name: name.to_owned(),
            alias: "",
            usage: usage.into(),
            kind,
            is_required: false,
            env: "",
            default_text: None,
        }
    }

    /// A string which is empty by default.
    pub fn string(name: &str, usage: impl Into<Cow<'static, str>>) -> Flag {
        Flag::new(name, Kind::String(Cow::Borrowed("")), usage)
    }

    pub fn required(self) -> Flag {
        Flag { is_required: true, ..self }
    }

    pub fn env(self, env: &'static str) -> Flag {
        Flag { env, ..self }
    }

    pub fn default_text(self, text: &'static str) -> Flag {
        Flag { default_text: Some(text), ..self }
    }

    /// The names with their dashes, and the usage with the default value.
    pub fn help(&self) -> (String, String) {
        let placeholder = if matches!(self.kind, Kind::Bool(_)) { "" } else { " value" };
        let names = [self.name.as_str(), self.alias].into_iter().filter(|n| !n.is_empty());
        let names: Vec<String> =
            names.map(|n| format!("{}{n}{placeholder}", if n.len() == 1 { "-" } else { "--" })).collect();
        let mut names = names.join(", ");
        if matches!(self.kind, Kind::Strings(_)) {
            names = format!("{names} [ {names} ]");
        }
        let default = match (self.default_text, &self.kind) {
            (Some(text), _) => text.to_owned(),
            (None, Kind::Bool(v)) => v.to_string(),
            (None, Kind::String(v)) if v.is_empty() => String::new(),
            (None, Kind::String(v)) => quote(v),
            (None, Kind::Strings(v)) => v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", "),
            (None, Kind::Int(v)) => v.to_string(),
            (None, Kind::Uint(v)) => v.to_string(),
            (None, Kind::Float(v)) => format_g(*v),
            (None, Kind::Duration(v)) => format_duration(Duration::from_nanos(v.unsigned_abs())),
            (None, Kind::Timestamp) => String::new(),
        };
        let default = if default.is_empty() { default } else { format!(" (default: {default})") };
        let env = match self.env {
            "" => String::new(),
            env if cfg!(windows) => format!(" [%{env}%]"),
            env => format!(" [${env}]"),
        };
        (names, format!("{}{env}", format!("{}{default}", self.usage).trim()))
    }
}
