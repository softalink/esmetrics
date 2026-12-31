//! `lib/formatutil`.
use esm_runtime::gofmt;

/// The size with a binary prefix, such as `1.5ki`.
pub fn humanize_bytes(mut size: f64) -> String {
    let mut prefix = "";
    for p in ["ki", "Mi", "Gi", "Ti", "Pi", "Ei", "Zi", "Yi"] {
        if size.abs() < 1024.0 {
            break;
        }
        prefix = p;
        size /= 1024.0;
    }
    gofmt::format_float(size, 'g', Some(4)) + prefix
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_get_binary_prefixes() {
        // The results of Go.
        for (size, want) in [
            (0.0, "0"),
            (-1023.0, "-1023"),
            (1.0, "1"),
            (999.0, "999"),
            (1023.0, "1023"),
            (1024.0, "1ki"),
            (1536.0, "1.5ki"),
            (1_048_575.0, "1024ki"),
            (1_234_567.0, "1.177Mi"),
            (123_456_789.0, "117.7Mi"),
            (5_368_709_120.0, "5Gi"),
            (1_474_560.0, "1.406Mi"),
            (1e30, "8.272e+05Yi"),
            (f64::NAN, "NaNYi"),
            (1023.99, "1024"),
            (5e-7, "5e-07"),
            (f64::INFINITY, "+InfYi"),
        ] {
            assert_eq!(humanize_bytes(size), want);
        }
    }
}
