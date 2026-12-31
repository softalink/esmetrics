//! Constants in templates.
use esm_runtime::gofmt::{quote, unquote};

use super::node::Number;
use crate::Result;

/// `strconv.Unquote` for double-quoted and raw strings.
pub(super) fn unquote_string(s: &str) -> Result<String> {
    let raw = s.strip_prefix('`').and_then(|s| s.strip_suffix('`'));
    raw.map(|s| s.replace('\r', "")).or_else(|| unquote(s)).ok_or_else(|| "invalid syntax".to_owned())
}

/// A character constant, whose value is the number of the character.
pub(super) fn parse_char(text: &str) -> Result<Number> {
    let body = &text[1..text.len() - 1];
    let s = match body {
        "\"" => Some("\"".to_owned()),
        r"\'" => Some("'".to_owned()),
        "" | "\\\"" => None,
        _ => unquote(&format!("\"{}\"", body.replace('"', "\\\""))),
    };
    let s = s.ok_or("invalid syntax")?;
    let mut chars = s.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err(format!("malformed character constant: {text}"));
    };
    let n = u32::from(c);
    Ok(Number { int: Some(n.into()), float: Some(n.into()), text: text.to_owned() })
}

/// `strconv.ParseUint(s, 0, 64)`.
fn parse_uint(s: &str) -> Option<u64> {
    let lower = s.to_ascii_lowercase();
    let (base, digits) = match lower.as_bytes() {
        [b'0', b'x', ..] => (16, &lower[2..]),
        [b'0', b'b', ..] => (2, &lower[2..]),
        [b'0', b'o', ..] => (8, &lower[2..]),
        [b'0', _, ..] => (8, &lower[1..]),
        _ => (10, lower.as_str()),
    };
    let is_separated = !digits.ends_with('_') && !digits.contains("__") && (base != 10 || !digits.starts_with('_'));
    let digits = digits.replace('_', "");
    // `from_str_radix` accepts signs.
    let is_valid = is_separated && !digits.is_empty() && digits.chars().all(|c| c.is_digit(base));
    is_valid.then(|| u64::from_str_radix(&digits, base).ok()).flatten()
}

/// `strconv.ParseInt(s, 0, 64)`.
fn parse_int(s: &str) -> Option<i64> {
    match s.strip_prefix('-') {
        Some(digits) => 0i64.checked_sub_unsigned(parse_uint(digits)?),
        None => i64::try_from(parse_uint(s.strip_prefix('+').unwrap_or(s))?).ok(),
    }
}

pub(super) fn parse_number(text: &str) -> Result<Number> {
    let int = parse_int(text);
    let float = int.map(|n| n as f64).or_else(|| parse_uint(text).map(|n| n as f64));
    let text = text.to_owned();
    if float.is_some() {
        return Ok(Number { int, float, text });
    }
    let has_mark = text.contains(['.', 'e', 'E', 'p', 'P']);
    match text.parse::<f64>().ok().filter(|f| f.is_finite()) {
        Some(_) if !has_mark => Err(format!("integer overflow: {}", quote(&text))),
        Some(f) => {
            let is_whole = f.fract() == 0.0;
            let int = (is_whole && (-9.2e18..9.2e18).contains(&f)).then_some(f as i64);
            Ok(Number { int, float: Some(f), text })
        }
        None => Err(format!("illegal number syntax: {}", quote(&text))),
    }
}
