//! Natural sort order, see <https://en.wikipedia.org/wiki/Natural_sort_order>.

/// Returns true if `a` is less than `b` using natural sort comparison.
pub fn less_natural(a: &str, b: &str) -> bool {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    let mut is_reverse = false;
    loop {
        if a.len() > b.len() {
            std::mem::swap(&mut a, &mut b);
            is_reverse = !is_reverse;
        }

        // Skip the common prefix except of decimal digits.
        let mut i = 0;
        while i < a.len() {
            let (ca, cb) = (a[i], b[i]);
            if ca.is_ascii_digit() {
                if cb.is_ascii_digit() {
                    break;
                }
                return !is_reverse;
            }
            if cb.is_ascii_digit() {
                return is_reverse;
            }
            if ca != cb {
                return if is_reverse { cb < ca } else { ca < cb };
            }
            i += 1;
        }
        a = &a[i..];
        b = &b[i..];
        if a.is_empty() {
            return !is_reverse && !b.is_empty();
        }

        // Collect digit prefixes for a and b and then compare them.
        let (Some((na, ia)), Some((nb, ib))) = (digit_prefix(a), digit_prefix(b)) else {
            // Too big integer. Fall back to string comparison.
            return if is_reverse { b < a } else { a < b };
        };
        if na != nb {
            return if is_reverse { nb < na } else { na < nb };
        }
        if ia != ib {
            return if is_reverse { ib < ia } else { ia < ib };
        }
        a = &a[ia..];
        b = &b[ib..];
    }
}

/// Returns the value and the length of the leading digits of `s`, or `None` if the value is too big.
fn digit_prefix(s: &[u8]) -> Option<(u64, usize)> {
    let mut n = u64::from(s[0] - b'0');
    let mut i = 1;
    while i < s.len() && s[i].is_ascii_digit() {
        if n > (u64::MAX - 9) / 10 {
            return None;
        }
        n = n * 10 + u64::from(s[i] - b'0');
        i += 1;
    }
    Some((n, i))
}

#[cfg(test)]
mod tests {
    #[test]
    fn less_natural() {
        let f = |a: &str, b: &str, expected: bool| {
            assert_eq!(super::less_natural(a, b), expected, "less_natural({a:?}, {b:?})");
        };

        // comparison with empty string
        f("", "", false);
        f("", "foo", true);
        f("foo", "", false);
        f("", "123", true);
        f("123", "", false);

        // identical values
        f("foo", "foo", false);
        f("123", "123", false);
        f("foo123", "foo123", false);
        f("123foo", "123foo", false);
        f("000", "000", false);
        f("00123", "00123", false);
        f("00foo", "00foo", false);
        f("abc00foo0123", "abc00foo0123", false);

        // identical values with different number of zeroes in front of them
        f("00123", "0123", false);
        f("0123", "00123", true);

        // numeric comparison
        f("123", "99", false);
        f("99", "123", true);

        // negative numbers (works unexpectedly - this is OK for natural sort order)
        f("-93", "5", false);
        f("5", "-93", true);
        f("-9", "-5", false);
        f("-5", "-9", true);
        f("-93", "foo", true);
        f("foo", "-93", false);
        f("foo-9", "foo-10", true);
        f("foo-10", "foo-9", false);

        // floating-point comparison (works unexpectedly - this is OK for natural sort order)
        f("1.23", "1.123", true);
        f("1.123", "1.23", false);

        // non-numeric comparison
        f("foo", "bar", false);
        f("fo", "bar", false);
        f("bar", "foo", true);
        f("bar", "fo", true);

        // comparison with common non-numeric prefix
        f("abc_foo", "abc_bar", false);
        f("abc_bar", "abc_foo", true);
        f("abc_foo", "abc_", false);
        f("abc_", "abc_foo", true);
        f("abc_123", "abc_foo", true);
        f("abc_foo", "abc_123", false);

        // comparison with common numeric prefix
        f("123foo", "123bar", false);
        f("123bar", "123foo", true);
        f("123", "123bar", true);
        f("123bar", "123", false);
        f("123_456", "123_78", false);
        f("123_78", "123_456", true);

        // too big integers - fall back to string order
        f("1234567890123456789012345", "1234567890123456789012345", false);
        f("1234567890123456789012345", "123456789012345678901234", false);
        f("123456789012345678901234", "1234567890123456789012345", true);
        f("193456789012345678901234", "1234567890123456789012345", false);
        f("123456789012345678901234", "1934567890123456789012345", true);
        f("1934", "1234567890123456789012345", false);
        f("1234567890123456789012345", "1934", true);

        // integers with many zeroes in front
        f("00000000000000000000000000123", "0000000000000000000000000045", false);
        f("0000000000000000000000000045", "00000000000000000000000000123", true);

        // unicode strings
        f("бвг", "мирг", true);
        f("мирг", "бвг", false);
        f("abcde", "мирг", true);
        f("мирг", "abcde", false);
        f("123", "мирг", true);
        f("мирг", "123", false);
        f("12345", "мирг", true);
        f("мирг", "12345", false);
    }
}
