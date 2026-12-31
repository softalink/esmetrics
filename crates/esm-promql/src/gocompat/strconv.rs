//! The bits of Go's `strconv` and `unicode` which Rust does differently.

/// `strconv.ParseFloat(s, 64)`. The error holds the value Go returns with `ErrRange`.
///
/// Hexadecimal literals are not supported.
pub(crate) fn parse_float(s: &str) -> Result<f64, Option<f64>> {
    let v: f64 = s.parse().map_err(|_| None)?;
    if v.is_infinite() && !s.bytes().any(|c| c == b'i' || c == b'I') {
        return Err(Some(v));
    }
    Ok(v)
}

/// The digits and the decimal exponent of the shortest representation of a finite `v` which
/// parses back to it. Ties are broken to even like in Go, unlike in Rust's `Display`.
fn shortest(v: f64) -> (String, i32) {
    let mut s = format!("{:e}", v.abs());
    let digits = s.find('e').map_or(0, |e| s[..e].len() - usize::from(s[..e].contains('.')));
    // The correctly rounded representation of the same length, if it round-trips.
    let rounded = format!("{:.*e}", digits.saturating_sub(1), v.abs());
    if rounded != s && rounded.parse() == Ok(v.abs()) {
        s = rounded;
    }
    let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let mut digits: String = mantissa.chars().filter(|&c| c != '.').collect();
    digits.truncate(digits.trim_end_matches('0').len().max(1));
    (digits, exp.parse().unwrap_or(0))
}

fn format_special(v: f64) -> Option<String> {
    if v.is_nan() {
        return Some("NaN".to_owned());
    }
    v.is_infinite().then(|| if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned())
}

fn fixed(sign: &str, digits: &str, exp: i32) -> String {
    let n = digits.len() as i32;
    if exp < 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize))
    } else if exp + 1 >= n {
        format!("{sign}{digits}{}", "0".repeat((exp + 1 - n) as usize))
    } else {
        let (int, frac) = digits.split_at((exp + 1) as usize);
        format!("{sign}{int}.{frac}")
    }
}

/// `strconv.FormatFloat(v, 'f', -1, 64)`
pub(crate) fn format_f(v: f64) -> String {
    format_special(v).unwrap_or_else(|| {
        let (digits, exp) = shortest(v);
        fixed(if v.is_sign_negative() { "-" } else { "" }, &digits, exp)
    })
}

/// `strconv.FormatFloat(v, 'g', -1, 64)` and `%g`.
pub(crate) fn format_g(v: f64) -> String {
    format_special(v).unwrap_or_else(|| {
        let (digits, exp) = shortest(v);
        let sign = if v.is_sign_negative() { "-" } else { "" };
        // With the shortest representation Go switches to %e when exp < -4 || exp >= 6.
        if (-4..6).contains(&exp) {
            return fixed(sign, &digits, exp);
        }
        let (first, rest) = digits.split_at(1);
        let dot = if rest.is_empty() { "" } else { "." };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{first}{dot}{rest}e{exp_sign}{:02}", exp.unsigned_abs())
    })
}

/// Letters which got case pairs after Unicode 15, the version of Go's tables.
fn is_newer_than_go(c: char) -> bool {
    matches!(u32::from(c), 0x277 | 0x27c | 0xa7dd | 0xa7e2 | 0xab4b | 0xab4c | 0xab6c | 0xab6d | 0x1df40..=0x1df7f)
}

/// `unicode.ToUpper`: the simple case mapping.
fn upper_rune(c: char) -> char {
    if is_newer_than_go(c) {
        return c;
    }
    let mut it = c.to_uppercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u,
        _ => match c as u32 {
            // The letters with a simple mapping but a longer full one.
            v @ (0x1f80..=0x1f87 | 0x1f90..=0x1f97 | 0x1fa0..=0x1fa7) => char::from_u32(v + 8).unwrap_or(c),
            0x1fb3 => '\u{1fbc}',
            0x1fc3 => '\u{1fcc}',
            0x1ff3 => '\u{1ffc}',
            _ => c,
        },
    }
}

/// `unicode.ToLower`
fn lower_rune(c: char) -> char {
    if is_newer_than_go(c) {
        return c;
    }
    // U+0130 is the only letter with a multi-rune lower case mapping.
    c.to_lowercase().next().unwrap_or(c)
}

fn map_runes(src: &[u8], f: fn(char) -> char) -> Vec<u8> {
    let mut dst = Vec::with_capacity(src.len());
    let mut buf = [0; 4];
    if src.is_ascii() {
        dst.extend(src.iter().map(|&b| f(b as char) as u8));
        return dst;
    }
    for chunk in src.utf8_chunks() {
        for c in chunk.valid().chars() {
            dst.extend_from_slice(f(c).encode_utf8(&mut buf).as_bytes());
        }
        // `strings.Map` replaces every invalid byte with U+FFFD.
        for _ in chunk.invalid() {
            dst.extend_from_slice("\u{fffd}".as_bytes());
        }
    }
    dst
}

/// `strings.ToUpper`
pub(crate) fn to_upper(src: &[u8]) -> Vec<u8> {
    map_runes(src, upper_rune)
}

/// `strings.ToLower`
pub(crate) fn to_lower(src: &[u8]) -> Vec<u8> {
    map_runes(src, lower_rune)
}
