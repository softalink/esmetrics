//! `flagutil.Bytes`: a size in bytes with optional suffixes.
use super::FlagValue;

/// A size flag supporting the suffixes KB, MB, GB, TB, KiB, MiB, GiB and TiB.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bytes {
    /// The parsed value.
    pub n: i64,
    value_string: String,
}

impl Bytes {
    /// `NewBytes`: a value holding `default_value`.
    pub fn new(default_value: i64) -> Self {
        Self { n: default_value, value_string: default_value.to_string() }
    }

    /// The value capped by the `isize` range.
    pub fn int_n(&self) -> isize {
        self.n.clamp(isize::MIN as i64, isize::MAX as i64) as isize
    }
}

impl FlagValue for Bytes {
    // `-help` compares against the zero value, which renders as an empty string.
    const ZERO_STRING: Option<&'static str> = Some("");

    fn parse(s: &str) -> Result<Self, String> {
        if s.is_empty() {
            return Ok(Self::default());
        }
        let value_string = normalize(s);
        Ok(Self { n: parse_normalized(&value_string)?, value_string })
    }

    fn to_flag_string(&self) -> String {
        self.value_string.clone()
    }

    fn usage_suffix(_: &str, _: &Self, _: &str) -> String {
        "\nSupports the following optional suffixes for `size` values: KB, MB, GB, TB, KiB, MiB, GiB, TiB".to_owned()
    }
}

/// `ParseBytes`: parses a size with an optional unit suffix.
pub fn parse_bytes(value: &str) -> Result<i64, String> {
    parse_normalized(&normalize(value))
}

fn parse_normalized(value: &str) -> Result<i64, String> {
    const UNITS: [(&str, f64); 8] = [
        ("KB", 1e3),
        ("MB", 1e6),
        ("GB", 1e9),
        ("TB", 1e12),
        ("KiB", 1024.0),
        ("MiB", 1_048_576.0),
        ("GiB", 1_073_741_824.0),
        ("TiB", 1_099_511_627_776.0),
    ];
    let (number, scale) =
        UNITS.iter().find_map(|&(suffix, scale)| Some((value.strip_suffix(suffix)?, scale))).unwrap_or((value, 1.0));
    let f: f64 = number.parse().map_err(|_| format!("strconv.ParseFloat: parsing {number:?}: invalid syntax"))?;
    Ok((f * scale) as i64)
}

pub(crate) fn normalize(s: &str) -> String {
    s.to_uppercase().replace('I', "i")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_set_failure() {
        for value in ["foobar", "5foobar", "aKB", "134xMB", "2.43sdfGb", "aKiB", "134xMiB", "2.43sdfGIb"] {
            let mut b = Bytes::default();
            assert!(b.set(value).is_err(), "expecting non-nil error in b.set({value:?})");
        }
    }

    #[test]
    fn bytes_set_success() {
        for (value, want) in [
            ("", 0),
            ("0", 0),
            ("1", 1),
            ("-1234", -1234),
            ("123.456", 123),
            ("1KiB", 1024),
            ("1.5kib", 1536),
            ("23MiB", 23 * 1024 * 1024),
            ("0.25GiB", 268_435_456),
            ("1.25TiB", 1_374_389_534_720),
            ("1KB", 1000),
            ("1.5kb", 1500),
            ("23MB", 23 * 1000 * 1000),
            ("0.25GB", 250_000_000),
            ("1.25TB", 1_250_000_000_000),
        ] {
            let mut b = Bytes::default();
            b.set(value).unwrap();
            assert_eq!(b.n, want, "{value:?}");
            assert_eq!(b.to_flag_string(), normalize(value));
        }
    }
}
