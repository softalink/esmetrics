//! The Go `fmt` and `strconv` formats which have no equivalent in Rust's std.
use std::fmt::Write;

mod number;

pub use number::format_float;

/// `%g` for a float64: the shortest representation, with Go's exponent rules.
pub fn format_g(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_owned();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    let sci = format!("{v:e}");
    let Some((mantissa, exp)) = sci.split_once('e') else { return sci };
    let exp: i32 = exp.parse().unwrap_or(0);
    // With the shortest representation Go switches to %e when exp < -4 || exp >= 6.
    if !(-4..6).contains(&exp) {
        format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.unsigned_abs())
    } else {
        format!("{v}")
    }
}

/// `%.3e`, with Go's two-digit signed exponent.
pub fn format_e3(v: f64) -> String {
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    let s = format!("{v:.3e}");
    let Some((mantissa, exp)) = s.split_once('e') else { return s };
    let exp: i32 = exp.parse().unwrap_or(0);
    format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.unsigned_abs())
}

/// Approximation of `unicode.IsPrint`: controls, format characters and non-ASCII spaces aren't printable.
fn is_print(c: char) -> bool {
    !(c.is_control()
        || (c != ' ' && c.is_whitespace())
        || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}')
        || matches!(c, '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..))
}

/// [`quote`] as a log argument: the quotes are written apart from the text between them, so
/// `-loggerMaxArgLen` shortens the text and keeps the quotes, as it does for Go's `%q`.
pub struct Quoted<'a>(pub &'a str);

impl std::fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let quoted = quote(self.0);
        f.write_str("\"")?;
        f.write_str(&quoted[1..quoted.len() - 1])?;
        f.write_str("\"")
    }
}

/// `strconv.Quote`, i.e. `%q` of a string.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            c if is_print(c) => out.push(c),
            // Writing to a String cannot fail.
            c if c < ' ' || c == '\x7f' => _ = write!(out, "\\x{:02x}", c as u32),
            c if (c as u32) < 0x10000 => _ = write!(out, "\\u{:04x}", c as u32),
            c => _ = write!(out, "\\U{:08x}", c as u32),
        }
    }
    out.push('"');
    out
}

/// `strconv.Unquote` for a double-quoted string. `None` if `s` isn't a valid Go literal.
pub fn unquote(s: &str) -> Option<String> {
    let body = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = Vec::with_capacity(body.len());
    let mut chars = body.chars();
    let mut utf8 = [0u8; 4];
    while let Some(c) = chars.next() {
        let c = match c {
            '"' | '\n' => return None,
            '\\' => match chars.next()? {
                'a' => '\x07',
                'b' => '\x08',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'v' => '\x0b',
                c @ ('\\' | '"') => c,
                'x' => {
                    out.push(u8::try_from(read_digits(&mut chars, 2, 16, 0)?).ok()?);
                    continue;
                }
                c @ '0'..='7' => {
                    out.push(u8::try_from(read_digits(&mut chars, 2, 8, c.to_digit(8)?)?).ok()?);
                    continue;
                }
                'u' => char::from_u32(read_digits(&mut chars, 4, 16, 0)?)?,
                'U' => char::from_u32(read_digits(&mut chars, 8, 16, 0)?)?,
                _ => return None,
            },
            c => c,
        };
        out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn read_digits(chars: &mut std::str::Chars<'_>, n: usize, radix: u32, init: u32) -> Option<u32> {
    (0..n).try_fold(init, |acc, _| Some(acc * radix + chars.next()?.to_digit(radix)?))
}

/// `time.Duration.String`, e.g. `1h0m0s` or `1.5ms`.
pub fn format_duration(d: std::time::Duration) -> String {
    let ns = d.as_nanos();
    if ns == 0 {
        return "0s".to_owned();
    }
    let frac = |v: u128, unit: u128| {
        let mut s = (v / unit).to_string();
        let rem = v % unit;
        if rem != 0 {
            let width = unit.ilog10() as usize;
            let f = format!("{rem:0width$}");
            s.push('.');
            s.push_str(f.trim_end_matches('0'));
        }
        s
    };
    match ns {
        0..=999 => format!("{ns}ns"),
        1_000..=999_999 => format!("{}µs", frac(ns, 1_000)),
        1_000_000..=999_999_999 => format!("{}ms", frac(ns, 1_000_000)),
        _ => {
            let (hours, mins) = (ns / 3_600_000_000_000, ns / 60_000_000_000 % 60);
            let secs = frac(ns % 60_000_000_000, 1_000_000_000);
            match (hours, mins) {
                (0, 0) => format!("{secs}s"),
                (0, m) => format!("{m}m{secs}s"),
                (h, m) => format!("{h}h{m}m{secs}s"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn formats_like_go() {
        for (v, want) in [
            (0.0, "0"),
            (1.5, "1.5"),
            (100.0, "100"),
            (123456.0, "123456"),
            (1234567.0, "1.234567e+06"),
            (1e8, "1e+08"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-2.5e-7, "-2.5e-07"),
            (1234567.5, "1.2345675e+06"),
            (f64::INFINITY, "+Inf"),
        ] {
            assert_eq!(format_g(v), want, "{v}");
        }
        assert_eq!(format_e3(1e-9), "1.000e-09");
        assert_eq!(format_e3(1e18), "1.000e+18");
        assert_eq!(quote("a\"b\\\n\x01\u{2028}é"), "\"a\\\"b\\\\\\n\\x01\\u2028é\"");
        assert_eq!(unquote(r#""a\n\x41\101\u00e9""#).as_deref(), Some("a\nAAé"));
        assert_eq!(unquote(r#""\'""#), None);
        assert_eq!(format_duration(Duration::from_secs(3600)), "1h0m0s");
        assert_eq!(format_duration(Duration::from_secs(90)), "1m30s");
        assert_eq!(format_duration(Duration::from_micros(1500)), "1.5ms");
    }
}
