//! Writing JSON in the form of Go's `encoding/json`.
use std::collections::BTreeMap;
use std::fmt::Write;

use esm_gotemplate::time::{RFC3339_NANO, Time};

/// A JSON string with the escapes of `json.Marshal`.
pub fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' | '\0'..='\x1f' => {
                // Writing to a String cannot fail.
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A number as `json.Marshal` prints a float64.
pub fn float(v: f64) -> String {
    if v != 0.0 && !(1e-6..1e21).contains(&v.abs()) {
        let s = format!("{v:e}");
        return if s.contains("e-") { s } else { s.replace('e', "e+") };
    }
    v.to_string()
}

pub fn array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

pub fn string_map(m: &BTreeMap<String, String>) -> String {
    let members: Vec<String> = m.iter().map(|(k, v)| format!("{}:{}", string(k), string(v))).collect();
    format!("{{{}}}", members.join(","))
}

/// Builds an object member by member.
#[derive(Default)]
pub struct Object(String);

impl Object {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a member whose value is JSON already.
    #[must_use]
    pub fn raw(mut self, name: &str, value: impl std::fmt::Display) -> Self {
        let separator = if self.0.is_empty() { "" } else { "," };
        let _ = write!(self.0, "{separator}\"{name}\":{value}");
        self
    }

    #[must_use]
    pub fn str(self, name: &str, value: &str) -> Self {
        self.raw(name, string(value))
    }

    #[must_use]
    pub fn float(self, name: &str, value: f64) -> Self {
        self.raw(name, float(value))
    }

    #[must_use]
    pub fn time(self, name: &str, value: Time) -> Self {
        self.str(name, &value.format(RFC3339_NANO))
    }

    /// Adds the members of `other`.
    #[must_use]
    pub fn extend(mut self, other: Object) -> Self {
        if !self.0.is_empty() && !other.0.is_empty() {
            self.0.push(',');
        }
        self.0.push_str(&other.0);
        self
    }

    /// Adds the member only if `condition`, like `omitempty`.
    #[must_use]
    pub fn raw_if(self, condition: bool, name: &str, value: impl std::fmt::Display) -> Self {
        if condition { self.raw(name, value) } else { self }
    }

    pub fn finish(self) -> String {
        format!("{{{}}}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_like_go() {
        assert_eq!(string("a\"\\\n\u{1}<&>'\u{2028}é"), "\"a\\\"\\\\\\n\\u0001\\u003c\\u0026\\u003e'\\u2028é\"");
        for (v, want) in
            [(60.0, "60"), (0.5, "0.5"), (1e21, "1e+21"), (1e-7, "1e-7"), (0.0, "0"), (-1.5e300, "-1.5e+300")]
        {
            assert_eq!(float(v), want);
        }
        let o = Object::new().str("a", "b").raw_if(false, "c", 1).extend(Object::new().float("d", 1.0));
        assert_eq!(o.finish(), r#"{"a":"b","d":1}"#);
    }
}
