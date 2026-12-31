//! Port of `natural_compare.go`.

pub(crate) fn natural_less(mut a: &str, mut b: &str) -> bool {
    loop {
        let (a_prefix, a_tail) = split_non_num_prefix(a);
        let (b_prefix, b_tail) = split_non_num_prefix(b);
        (a, b) = (a_tail, b_tail);
        if a_prefix != b_prefix {
            return a_prefix < b_prefix;
        }
        if a.is_empty() || b.is_empty() {
            return a < b;
        }
        let (a_num, a_tail) = split_num_prefix(a);
        let (b_num, b_tail) = split_num_prefix(b);
        (a, b) = (a_tail, b_tail);
        if a_num != b_num {
            return a_num < b_num;
        }
    }
}

fn split_non_num_prefix(s: &str) -> (&str, &str) {
    s.split_at(s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len()))
}

fn split_num_prefix(s: &str) -> (i64, &str) {
    let (num, tail) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    // `strconv.Atoi` returns the maximum value on overflow.
    (num.parse().unwrap_or(i64::MAX), tail)
}

#[cfg(test)]
mod tests {
    use super::natural_less as less;
    use crate::testdata::{rows, str};

    #[test]
    fn natural_less() {
        for row in rows("TestNaturalLess", "f", 14) {
            let (a, b) = (str(&row[0]), str(&row[1]));
            assert_eq!(less(a, b), row[2] == true, "natural_less({a:?}, {b:?})");
        }
    }
}
