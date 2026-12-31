//! `strconv.FormatFloat`.

fn exponent_text(exp: i32) -> String {
    format!("e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.unsigned_abs())
}

/// Splits Rust's `d.ddde±x` into the digits and the exponent.
fn split_exponent(s: &str) -> (&str, i32) {
    s.split_once('e').map_or((s, 0), |(digits, exp)| (digits, exp.parse().unwrap_or(0)))
}

/// Formats `v` with the verb `e`, `f` or `g`. Without a precision the shortest exact form is used.
pub fn format_float(v: f64, verb: char, precision: Option<usize>) -> String {
    if v.is_nan() {
        return "NaN".to_owned();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    match verb {
        'e' => {
            let s = precision.map_or_else(|| format!("{v:e}"), |p| format!("{v:.p$e}"));
            let (digits, exp) = split_exponent(&s);
            format!("{digits}{}", exponent_text(exp))
        }
        'g' => format_general(v, precision),
        _ => precision.map_or_else(|| v.to_string(), |p| format!("{v:.p$}")),
    }
}

fn format_general(v: f64, precision: Option<usize>) -> String {
    let s = match precision {
        None => format!("{v:e}"),
        Some(p) => format!("{v:.*e}", p.max(1) - 1),
    };
    let (digits, exp) = split_exponent(&s);
    let digits = if digits.contains('.') { digits.trim_end_matches('0').trim_end_matches('.') } else { digits };
    // Without a precision the decision is that for a precision of 6.
    let limit = i32::try_from(precision.unwrap_or(6).max(1)).unwrap_or(i32::MAX);
    if exp < -4 || exp >= limit {
        return format!("{digits}{}", exponent_text(exp));
    }
    let significant = digits.bytes().filter(u8::is_ascii_digit).count() as i32;
    format!("{v:.*}", usize::try_from(significant - 1 - exp).unwrap_or(0))
}
