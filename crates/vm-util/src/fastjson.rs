//! The parts of `github.com/valyala/fastjson` the parsers depend on: object keys keep their
//! order and duplicates, numbers stay unparsed, and `nan` and `inf` are numbers.
use std::borrow::Cow;
use std::fmt::Write;

use anyhow::{Result, anyhow, bail};

use crate::fastfloat;
use crate::slicesutil::recycle_vec;
use crate::stringsutil::quote_bytes;

const MAX_DEPTH: usize = 300;
/// The number of bytes quoted from each end of a longer unparsed tail.
const TAIL_END_LEN: usize = 40;

/// The members of an object.
pub type Members<'a> = Vec<(Cow<'a, [u8]>, Value<'a>)>;

/// The arrays of parsed values, kept to parse the next value without allocations.
#[derive(Debug, Default)]
pub struct Cache<'a> {
    arrays: Vec<Vec<Value<'a>>>,
    objects: Vec<Members<'a>>,
}

impl<'a> Cache<'a> {
    /// Takes back the arrays of a value which is no longer needed.
    pub fn reclaim(&mut self, v: Value<'a>) {
        match v {
            Value::Array(mut a) => {
                a.drain(..).for_each(|v| self.reclaim(v));
                self.arrays.push(a);
            }
            Value::Object(mut m) => {
                m.drain(..).for_each(|(_, v)| self.reclaim(v));
                self.objects.push(m);
            }
            _ => {}
        }
    }

    /// Empties the arrays, so they can hold values of another buffer.
    pub fn recycle<'b>(self) -> Cache<'b> {
        // One line with very many containers must not stay in a pool for good.
        const MAX_RETAINED_ARRAYS: usize = 1024;
        if self.arrays.len() + self.objects.len() > MAX_RETAINED_ARRAYS {
            return Cache::default();
        }
        Cache {
            arrays: self.arrays.into_iter().map(recycle_vec).collect(),
            objects: self.objects.into_iter().map(recycle_vec).collect(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Value<'a> {
    Null,
    Bool(bool),
    Number(&'a [u8]),
    String(Cow<'a, [u8]>),
    Array(Vec<Value<'a>>),
    Object(Members<'a>),
}

impl<'a> Value<'a> {
    pub fn parse(s: &'a [u8]) -> Result<Self> {
        Self::parse_with(s, &mut Cache::default())
    }

    /// Like [`Value::parse`], using the arrays of `cache`.
    pub fn parse_with(s: &'a [u8], cache: &mut Cache<'a>) -> Result<Self> {
        let mut p = Parser { s, depth: 0, cache };
        let v = p.value().map_err(|e| anyhow!("cannot parse JSON: {e}; unparsed tail: {}", p.tail()))?;
        p.skip_ws();
        if !p.s.is_empty() {
            bail!("unexpected tail: {}", p.tail());
        }
        Ok(v)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(true) => "true",
            Value::Bool(false) => "false",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    /// `Get(keys...)`: follows the keys of objects and the indexes of arrays.
    pub fn get_path(&self, keys: &[impl AsRef<str>]) -> Option<&Value<'a>> {
        keys.iter().try_fold(self, |v, key| match v {
            Value::Array(a) => a.get(key.as_ref().parse::<usize>().ok()?),
            _ => v.get(key.as_ref()),
        })
    }

    /// The first member named `key` of an object.
    pub fn get(&self, key: &str) -> Option<&Value<'a>> {
        match self {
            Value::Object(m) => m.iter().find(|(k, _)| **k == *key.as_bytes()).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn object(&self) -> Result<&Members<'a>> {
        match self {
            Value::Object(m) => Ok(m),
            _ => bail!("value doesn't contain object; it contains {}", self.type_name()),
        }
    }

    pub fn array(&self) -> Result<&[Value<'a>]> {
        match self {
            Value::Array(a) => Ok(a),
            _ => bail!("value doesn't contain array; it contains {}", self.type_name()),
        }
    }

    pub fn string_bytes(&self) -> Result<&[u8]> {
        match self {
            Value::String(s) => Ok(s),
            _ => bail!("value doesn't contain string; it contains {}", self.type_name()),
        }
    }

    /// `GetStringBytes(key)`: empty if missing or not a string.
    pub fn get_string_bytes(&self, key: &str) -> &[u8] {
        self.get(key).and_then(|v| v.string_bytes().ok()).unwrap_or_default()
    }

    pub fn float64(&self) -> Result<f64> {
        match self {
            Value::Number(n) => fastfloat::parse(n),
            _ => bail!("value doesn't contain number; it contains {}", self.type_name()),
        }
    }

    pub fn int64(&self) -> Result<i64> {
        match self {
            Value::Number(n) => fastfloat::parse_int64(n),
            _ => bail!("value doesn't contain number; it contains {}", self.type_name()),
        }
    }

    pub fn uint64(&self) -> Result<u64> {
        match self {
            Value::Number(n) => fastfloat::parse_uint64(n),
            _ => bail!("value doesn't contain number; it contains {}", self.type_name()),
        }
    }

    fn write(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(&String::from_utf8_lossy(n)),
            Value::String(s) => out.push_str(&quote_bytes(s)),
            Value::Array(a) => {
                out.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write(out);
                }
                out.push(']');
            }
            Value::Object(m) => {
                out.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write!(out, "{}:", quote_bytes(k));
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

impl std::fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::new();
        self.write(&mut out);
        f.write_str(&out)
    }
}

struct Parser<'a, 'c> {
    s: &'a [u8],
    depth: usize,
    cache: &'c mut Cache<'a>,
}

impl<'a> Parser<'a, '_> {
    /// The rest of the input as quoted in errors, which is fastjson's `startEndString`.
    fn tail(&self) -> String {
        let s = self.s;
        if s.len() <= 2 * TAIL_END_LEN {
            return quote_bytes(s);
        }
        quote_bytes(&[&s[..TAIL_END_LEN], b"...", &s[s.len() - TAIL_END_LEN..]].concat())
    }

    fn skip_ws(&mut self) {
        let n = self.s.iter().take_while(|&&c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')).count();
        self.s = &self.s[n..];
    }

    fn eat(&mut self, c: u8) -> bool {
        self.skip_ws();
        let found = self.s.first() == Some(&c);
        if found {
            self.s = &self.s[1..];
        }
        found
    }

    fn literal(&mut self, word: &[u8]) -> bool {
        let found = self.s.starts_with(word);
        if found {
            self.s = &self.s[word.len()..];
        }
        found
    }

    fn value(&mut self) -> Result<Value<'a>> {
        self.skip_ws();
        let Some(&c) = self.s.first() else {
            bail!("cannot parse empty string");
        };
        match c {
            b'{' | b'[' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    bail!("too big depth for the nested JSON; it exceeds {MAX_DEPTH}");
                }
                self.s = &self.s[1..];
                let v = if c == b'{' {
                    self.object().map_err(|e| anyhow!("cannot parse object: {e}"))
                } else {
                    self.array().map_err(|e| anyhow!("cannot parse array: {e}"))
                };
                self.depth -= 1;
                v
            }
            b'"' => Ok(Value::String(self.string().map_err(|e| anyhow!("cannot parse string: {e}"))?)),
            b't' if self.literal(b"true") => Ok(Value::Bool(true)),
            b'f' if self.literal(b"false") => Ok(Value::Bool(false)),
            b'n' if self.literal(b"null") => Ok(Value::Null),
            b't' | b'f' => bail!("unexpected value found: {}", quote_bytes(self.s)),
            b'n' if !self.s.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(b"nan")) => {
                bail!("unexpected value found: {}", quote_bytes(self.s))
            }
            _ => self.number().map_err(|e| anyhow!("cannot parse number: {e}")),
        }
    }

    fn object(&mut self) -> Result<Value<'a>> {
        let mut m = self.cache.objects.pop().unwrap_or_default();
        if self.eat(b'}') {
            return Ok(Value::Object(m));
        }
        if self.s.is_empty() {
            bail!("missing '}}'");
        }
        loop {
            self.skip_ws();
            if self.s.first() != Some(&b'"') {
                // The two quotes are in the text of fastjson.
                bail!("cannot find opening '\"\" for object key");
            }
            let key = self.string().map_err(|e| anyhow!("cannot parse object key: {e}"))?;
            if !self.eat(b':') {
                bail!("missing ':' after object key");
            }
            m.push((key, self.value().map_err(|e| anyhow!("cannot parse object value: {e}"))?));
            if self.eat(b'}') {
                return Ok(Value::Object(m));
            }
            if !self.eat(b',') {
                if self.s.is_empty() {
                    bail!("unexpected end of object");
                }
                bail!("missing ',' after object value");
            }
        }
    }

    fn array(&mut self) -> Result<Value<'a>> {
        let mut a = self.cache.arrays.pop().unwrap_or_default();
        if self.eat(b']') {
            return Ok(Value::Array(a));
        }
        if self.s.is_empty() {
            bail!("missing ']'");
        }
        loop {
            a.push(self.value().map_err(|e| anyhow!("cannot parse array value: {e}"))?);
            if self.eat(b']') {
                return Ok(Value::Array(a));
            }
            if !self.eat(b',') {
                if self.s.is_empty() {
                    bail!("unexpected end of array");
                }
                bail!("missing ',' after array value");
            }
        }
    }

    fn number(&mut self) -> Result<Value<'a>> {
        let mut n = 0;
        for (i, &c) in self.s.iter().enumerate() {
            if c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'e' | b'E' | b'+') {
                n = i + 1;
                continue;
            }
            // A special value such as `inf`, `-Inf` or `NaN`.
            if i == 0 || (i == 1 && (self.s[0] == b'-' || self.s[0] == b'+')) {
                let rest = &self.s[i..];
                if rest.len() >= 3 && (rest[..3].eq_ignore_ascii_case(b"inf") || rest[..3].eq_ignore_ascii_case(b"nan"))
                {
                    n = i + 3;
                } else {
                    // A sign alone doesn't start a number.
                    n = 0;
                }
            }
            break;
        }
        if n == 0 {
            bail!("unexpected char: {}", quote_bytes(&self.s[..1]));
        }
        let (raw, rest) = self.s.split_at(n);
        self.s = rest;
        Ok(Value::Number(raw))
    }

    fn string(&mut self) -> Result<Cow<'a, [u8]>> {
        self.s = &self.s[1..];
        let s = self.s;
        let Some(n) = s.iter().position(|&c| c == b'"' || c == b'\\') else {
            return Err(self.unterminated_string());
        };
        if s[n] == b'"' {
            self.s = &s[n + 1..];
            return Ok(Cow::Borrowed(&s[..n]));
        }
        let mut out = s[..n].to_vec();
        self.s = &s[n..];
        loop {
            let Some((&c, rest)) = self.s.split_first() else {
                return Err(self.unterminated_string());
            };
            self.s = rest;
            match c {
                b'"' => return Ok(Cow::Owned(out)),
                b'\\' => {
                    let Some((&e, rest)) = self.s.split_first() else {
                        return Err(self.unterminated_string());
                    };
                    self.s = rest;
                    match e {
                        b'"' | b'\\' | b'/' => out.push(e),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => self.unicode_escape(&mut out),
                        // Unknown escapes are kept as is.
                        _ => out.extend_from_slice(&[b'\\', e]),
                    }
                }
                c => out.push(c),
            }
        }
    }

    /// fastjson leaves no unparsed tail after a string without the closing quote.
    fn unterminated_string(&mut self) -> anyhow::Error {
        self.s = b"";
        anyhow!("missing closing '\"'")
    }

    /// Decodes a `\uXXXX` escape as fastjson does, keeping the ones it can't decode.
    fn unicode_escape(&mut self, out: &mut Vec<u8>) {
        // `strconv.ParseUint` takes no sign, unlike `from_str_radix`.
        let hex4 = |s: &[u8]| {
            let h = s.get(..4).filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()
        };
        let digits = self.s;
        let Some(mut x) = hex4(digits) else {
            out.extend_from_slice(b"\\u");
            return;
        };
        self.s = &digits[4..];
        if (0xD800..0xE000).contains(&x) {
            let Some(low) = self.s.strip_prefix(b"\\u").and_then(hex4) else {
                out.extend_from_slice(b"\\u");
                out.extend_from_slice(&digits[..4]);
                return;
            };
            self.s = &self.s[6..];
            x = if x < 0xDC00 && (0xDC00..0xE000).contains(&low) {
                0x10000 + ((x - 0xD800) << 10) + (low - 0xDC00)
            } else {
                0xFFFD
            };
        }
        let c = char::from_u32(x).unwrap_or('\u{FFFD}');
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::Value;

    /// The expected texts are the output of `fastjson.Parser.Parse` for the same inputs.
    #[test]
    fn error_texts() {
        let f = |s: &str, want: &str| assert_eq!(Value::parse(s.as_bytes()).unwrap_err().to_string(), want, "{s:?}");
        f("", r#"cannot parse JSON: cannot parse empty string; unparsed tail: """#);
        f(
            "{garbage",
            r#"cannot parse JSON: cannot parse object: cannot find opening '"" for object key; unparsed tail: "garbage""#,
        );
        f("{", r#"cannot parse JSON: cannot parse object: missing '}'; unparsed tail: """#);
        f("[", r#"cannot parse JSON: cannot parse array: missing ']'; unparsed tail: """#);
        f("[1", r#"cannot parse JSON: cannot parse array: unexpected end of array; unparsed tail: """#);
        f("[1 2]", r#"cannot parse JSON: cannot parse array: missing ',' after array value; unparsed tail: "2]""#);
        f(
            "[1,",
            r#"cannot parse JSON: cannot parse array: cannot parse array value: cannot parse empty string; unparsed tail: """#,
        );
        f(r#"{"a" 1}"#, r#"cannot parse JSON: cannot parse object: missing ':' after object key; unparsed tail: "1}""#);
        f(r#"{"a":1"#, r#"cannot parse JSON: cannot parse object: unexpected end of object; unparsed tail: """#);
        f(
            r#"{"a":1;"#,
            r#"cannot parse JSON: cannot parse object: missing ',' after object value; unparsed tail: ";""#,
        );
        f(
            r#"{"a"#,
            r#"cannot parse JSON: cannot parse object: cannot parse object key: missing closing '"'; unparsed tail: """#,
        );
        f(r#""a"#, r#"cannot parse JSON: cannot parse string: missing closing '"'; unparsed tail: """#);
        f(
            r#"{"a":tru}"#,
            r#"cannot parse JSON: cannot parse object: cannot parse object value: unexpected value found: "tru}"; unparsed tail: "tru}""#,
        );
        f("nul", r#"cannot parse JSON: unexpected value found: "nul"; unparsed tail: "nul""#);
        f("-x", r#"cannot parse JSON: cannot parse number: unexpected char: "-"; unparsed tail: "-x""#);
        f("1 2", r#"unexpected tail: "2""#);
        f(
            "[-]",
            r#"cannot parse JSON: cannot parse array: cannot parse array value: cannot parse number: unexpected char: "-"; unparsed tail: "-]""#,
        );
        let long = format!("{{{}{}", "a".repeat(50), "b".repeat(50));
        let tail = format!("{}...{}", "a".repeat(40), "b".repeat(40));
        f(
            &long,
            &format!(
                r#"cannot parse JSON: cannot parse object: cannot find opening '"" for object key; unparsed tail: "{tail}""#
            ),
        );
    }
}
