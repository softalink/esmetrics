//! The small building blocks of the config: headers, regexps and query args.
use anyhow::{Context, Result, bail};
use esm_http::promauth;
use esm_util::regexutil::{self, CompiledRegex};
use yaml_rust2::Yaml;

use super::super::yaml;

/// A `Name: Value` header.
#[derive(Clone)]
pub(in super::super) struct Header {
    pub name: String,
    pub value: String,
    original: String,
}

impl PartialEq for Header {
    fn eq(&self, other: &Self) -> bool {
        self.original == other.original
    }
}

impl Header {
    pub fn new(name: &str, value: &str) -> Self {
        Header { name: name.to_owned(), value: value.to_owned(), original: String::new() }
    }

    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        let original = yaml::string(v)?;
        // The error of Go shows the text, which may be a secret.
        let Some((name, value)) = original.split_once(':') else {
            bail!(
                "missing separator char ':' between Name and Value in the header of {} bytes; expected format - 'Name: Value'",
                original.len()
            );
        };
        Ok(Header { name: name.trim().to_owned(), value: value.trim().to_owned(), original })
    }
}

/// An anchored regular expression.
pub(in super::super) struct Regex {
    re: CompiledRegex,
    original: String,
}

impl PartialEq for Regex {
    fn eq(&self, other: &Self) -> bool {
        self.original == other.original
    }
}

impl Regex {
    pub fn new(s: &str) -> Result<Self> {
        let re =
            regexutil::compile(&format!("^(?:{s})$")).with_context(|| format!("cannot build regexp from {s:?}"))?;
        Ok(Regex { re, original: s.to_owned() })
    }

    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        Self::new(&yaml::string(v)?)
    }

    pub fn is_match(&self, s: impl AsRef<[u8]>) -> bool {
        self.re.is_match(s)
    }
}

/// A `name=value` or `name=~regex` filter of query args.
pub(in super::super) struct QueryArg {
    pub name: String,
    pub value: Regex,
    original: String,
}

impl PartialEq for QueryArg {
    fn eq(&self, other: &Self) -> bool {
        self.original == other.original
    }
}

/// Go's `regexp.QuoteMeta`.
pub(in super::super) fn quote_meta(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl QueryArg {
    pub fn from_yaml(v: &Yaml) -> Result<Self> {
        Self::new(&yaml::string(v)?)
    }

    pub fn new(original: &str) -> Result<Self> {
        let Some((name, expr)) = original.split_once('=') else {
            bail!(
                "missing separator char '=' between Name and Value in the query arg {original:?}; expected format - 'name=value' or 'name=~regex'"
            );
        };
        let expr = expr.strip_prefix('~').map_or_else(|| quote_meta(expr), str::to_owned);
        // As in Go, the expression is YAML again, so quotes around it are removed.
        let value = promauth::yaml::parse(&expr)
            .and_then(|v| Regex::from_yaml(&v))
            .with_context(|| format!("cannot unmarshal regex for {name:?} query arg"))?;
        Ok(QueryArg { name: name.to_owned(), value, original: original.to_owned() })
    }
}

/// Decodes the items of a list. Null items are dropped, and `null_field` remembers the first field having them.
pub(super) fn items<T>(
    v: &Yaml,
    go_type: &str,
    field: &'static str,
    null_field: &mut Option<&'static str>,
    decode: impl Fn(&Yaml) -> Result<T>,
) -> Result<Vec<T>> {
    let items = yaml::list(v, go_type)?;
    if items.iter().any(Yaml::is_null) {
        null_field.get_or_insert(field);
    }
    items.iter().filter(|v| !v.is_null()).map(decode).collect()
}

/// Fails if the field had null items.
pub(super) fn check_null_items(null_field: Option<&'static str>) -> Result<()> {
    match null_field {
        Some(field) => bail!("`{field}` must not contain null entries"),
        None => Ok(()),
    }
}

/// The headers to change in requests and responses.
#[derive(Clone, Default, PartialEq)]
pub(in super::super) struct HeadersConf {
    pub request_headers: Vec<Header>,
    pub response_headers: Vec<Header>,
    pub keep_original_host: Option<bool>,
    pub has_any_placeholders: bool,
    pub null_field: Option<&'static str>,
}

impl HeadersConf {
    /// Sets the field `key`. Returns false if it belongs to others.
    pub fn set_yaml_field(&mut self, key: &str, v: &Yaml) -> Result<bool> {
        let null = &mut self.null_field;
        match key {
            "headers" => self.request_headers = items(v, "[]*main.Header", "headers", null, Header::from_yaml)?,
            "response_headers" => {
                self.response_headers = items(v, "[]*main.Header", "response_headers", null, Header::from_yaml)?;
            }
            "keep_original_host" => self.keep_original_host = yaml::optional(v, yaml::boolean)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn validate(&self) -> Result<()> {
        check_null_items(self.null_field)
    }
}
