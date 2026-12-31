//! Byte strings which aren't valid UTF-8 are kept, matched and interned as in Go.
use std::sync::Arc;

use esm_util::bytesutil::{FastStringMatcher, FastStringTransformer, intern_bytes};
use esm_util::regexutil::{PromRegex, Regex};

/// Extracted from Go by a script.
#[rustfmt::skip]
const INPUTS: &[&[u8]] = &[
    b"",
    b"a",
    b"\xff",
    b"\x80",
    b"\xc0\xaf",
    b"\xe2\x82",
    b"\xed\xa0\x80",
    b"\xf4\x90\x80\x80",
    b"a\xffb",
    b"a\xfeb",
    b"a\xe2\x82b",
    b"\xef\xbf\xbd",
    b"a\xef\xbf\xbdb",
    b"a\xff",
    b"a\xffx",
    b"\xffa",
    b"\xffb\xff",
    b"b\xffb\xffb",
    b"foo\xff1",
    b"\xfffoo",
    b"xx\xffy",
    b"\xc3\xa9\xff",
    b"a\xffz",
    b"a\xc3z",
    b"aaa\xffx",
    b"a\xffA\xfeb",
];

/// An expression and, per input, the results of Go's `NewRegex` and `NewPromRegex` matchers.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (r".", "01111111111111111111111111", "01110000000100000000000000"),
    (r"..", "00001111111011111111111111", "00001100000001010000010000"),
    (r"...", "00000011111010101111101111", "00000010110010101000001100"),
    (r"[^a]", "00111111111111111111111111", "00110000000100000000000000"),
    (r"\PL", "00111111111111111111111111", "00110000000100000000000000"),
    (r"[a-z]+", "01000000111011111111101111", "01000000000000000000000000"),
    (r"a.b", "00000000110010000000000000", "00000000110010000000000000"),
    (r"a..b", "00000000001000000000000000", "00000000001000000000000000"),
    (r"a.*b", "00000000111010000000000001", "00000000111010000000000001"),
    (r"a.+b", "00000000111010000000000001", "00000000111010000000000001"),
    (r".*", "11111111111111111111111111", "11111111111111111111111111"),
    (r".+", "01111111111111111111111111", "01111111111111111111111111"),
    (r"a.*", "01000000111011110000001111", "01000000111011100000001111"),
    (r"a.+", "00000000111011100000001111", "00000000111011100000001111"),
    (r".*b.*", "00000000111010001100000001", "00000000111010001100000001"),
    (r".+b.+", "00000000000000001100000000", "00000000000000001100000000"),
    (r"foo|bar", "00000000000000000011000000", "00000000000000000000000000"),
    (r"a(x|y)", "00000000000000000000000000", "00000000000000000000000000"),
    (r"a.*(x|y)", "00000000000000100000000010", "00000000000000100000000010"),
    (r"x.+y|z", "00000000000000000000101100", "00000000000000000000100000"),
    (r"a\b.", "00000000111011100000001111", "00000000000001000000000000"),
    (r"a\B.", "00000000000000000000000010", "00000000000000000000000000"),
    (r"�", "00000000000110000000000000", "00000000000100000000000000"),
    (r"a�b", "00000000000010000000000000", "00000000000010000000000000"),
    (r"(?i)a.B", "00000000110010000000000001", "00000000110010000000000000"),
    (r"é.", "00000000000000000000010000", "00000000000000000000010000"),
    (r"a[^\n]*z", "00000000000000000000001100", "00000000000000000000001100"),
    (r"foo(.[0-9])?", "00000000000000000011000000", "00000000000000000010000000"),
    (r"(a|b).(c|d)", "00000000000000000000000000", "00000000000000000000000000"),
];

#[test]
fn matches_bytes_like_go() {
    for &(expr, regex, prom_regex) in ROWS {
        let r = Regex::new(expr).unwrap();
        let pr = PromRegex::new(expr).unwrap();
        let got = |f: &dyn Fn(&[u8]) -> bool| INPUTS.iter().map(|s| if f(s) { '1' } else { '0' }).collect::<String>();
        // Twice, so cached results are checked too.
        for _ in 0..2 {
            assert_eq!(got(&|s| r.match_string(s)), regex, "Regex {expr:?}");
            assert_eq!(got(&|s| pr.match_string(s)), prom_regex, "PromRegex {expr:?}");
        }
    }
}

#[test]
fn keeps_distinct_byte_strings_distinct() {
    let (a, b) = (intern_bytes(b"a\xffb"), intern_bytes(b"a\xfeb"));
    assert_eq!((&a[..], &b[..]), (&b"a\xffb"[..], &b"a\xfeb"[..]));
    assert!(Arc::ptr_eq(&a, &intern_bytes(b"a\xffb")));

    let fsm = FastStringMatcher::<[u8]>::new(|s| s.contains(&0xff));
    let fst = FastStringTransformer::<[u8]>::new(|s| s.to_ascii_uppercase());
    for _ in 0..2 {
        assert!(fsm.matches(b"a\xffb"));
        assert!(!fsm.matches(b"a\xfeb"));
        assert_eq!(&fst.transform(b"a\xffb")[..], b"A\xffB");
        assert_eq!(&fst.transform(b"a\xfeb")[..], b"A\xfeB");
    }
}
