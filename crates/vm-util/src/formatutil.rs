//! `lib/formatutil`.

/// Returns human-readable representation of size in bytes with 1024 base.
pub fn humanize_bytes(mut size: f64) -> String {
    let mut prefix = "";
    for p in ["ki", "Mi", "Gi", "Ti", "Pi", "Ei", "Zi", "Yi"] {
        if size.abs() < 1024.0 {
            break;
        }
        prefix = p;
        size /= 1024.0;
    }
    format!("{}{prefix}", format_g4(size))
}

/// `%.4g` for a value which needs no exponent.
fn format_g4(v: f64) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    let decimals = (3 - v.abs().log10().floor() as i32).max(0) as usize;
    let s = format!("{v:.decimals$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanize_bytes_like_go() {
        // The expected values come from Go.
        for (size, want) in [
            (0.0, "0"),
            (1.0, "1"),
            (999.0, "999"),
            (1023.0, "1023"),
            (1024.0, "1ki"),
            (1536.0, "1.5ki"),
            (1_048_575.0, "1024ki"),
            (1_234_567.0, "1.177Mi"),
            (123_456_789.0, "117.7Mi"),
            (5_368_709_120.0, "5Gi"),
        ] {
            assert_eq!(humanize_bytes(size), want, "{size}");
        }
    }
}
