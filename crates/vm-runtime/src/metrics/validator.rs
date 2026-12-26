//! `metrics.ValidateMetric`.

/// Validates a metric name with optional labels, such as `foo{bar="baz",aaa="b"}`.
pub fn validate_metric(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("metric cannot be empty".to_owned());
    }
    if s.contains('\n') {
        return Err("metric cannot contain line breaks".to_owned());
    }
    let Some((ident, rest)) = s.split_once('{') else { return validate_ident(s) };
    validate_ident(ident)?;
    let tags = rest.strip_suffix('}').ok_or_else(|| format!("missing closing curly brace at the end of {ident:?}"))?;
    validate_tags(tags)
}

fn validate_tags(mut s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Ok(());
    }
    loop {
        let (ident, rest) = s.split_once('=').ok_or_else(|| format!("missing `=` after {s:?}"))?;
        validate_ident(ident)?;
        s = rest
            .strip_prefix('"')
            .ok_or_else(|| format!("missing starting `\"` for {ident:?} value; tail={rest:?}"))?;
        loop {
            let n = s.find('"').ok_or_else(|| format!("missing trailing `\"` for {ident:?} value; tail={s:?}"))?;
            let backslashes = n - s[..n].trim_end_matches('\\').len();
            s = &s[n + 1..];
            if backslashes % 2 == 0 {
                break;
            }
        }
        if s.is_empty() {
            return Ok(());
        }
        s = s.strip_prefix(',').ok_or_else(|| format!("missing `,` after {ident:?} value; tail={s:?}"))?;
        s = s.trim_start_matches(' ');
    }
}

fn validate_ident(s: &str) -> Result<(), String> {
    let first_ok = |c: char| c.is_ascii_alphabetic() || matches!(c, '_' | ':' | '.');
    if s.starts_with(first_ok) && s.chars().all(|c| first_ok(c) || c.is_ascii_digit()) {
        Ok(())
    } else {
        Err(format!("invalid identifier {s:?}"))
    }
}
