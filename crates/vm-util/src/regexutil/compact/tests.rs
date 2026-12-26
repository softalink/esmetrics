use super::Program;
use crate::regexutil::compile::compile;
use crate::regexutil::syntax::{self, flags};

/// Both matchers must agree, on short inputs built from the chars which the expressions mention.
#[test]
fn agrees_with_the_regex_crate() {
    let atoms = [
        "a",
        "b",
        "é",
        ".",
        r"\pL",
        r"\PL",
        "[^a]",
        "[a-c1]",
        r"\d",
        r"\s",
        "(?i:k)",
        "(?i:aé)",
        r"\b",
        r"\B",
        "^",
        "$",
        r"\A",
        r"\z",
        "(?m:^)",
        "(?m:$)",
        "(?s:.)",
        "(a|b1)",
        "()",
        "(a*)",
        r"[^\x00-\x{10FFFF}]",
    ];
    let repeats = ["", "*", "+", "?", "{2}", "{1,3}", "{2,}", "{0}", "*?"];
    let alphabet = ['a', 'b', 'é', '1', ' ', '\n', '_', 'k', '\u{212A}', 'A', 'É'];

    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };

    let (mut checked, mut matched) = (0, 0);
    for _ in 0..3000 {
        let mut expr = String::new();
        for i in 0..1 + random(4) {
            if i > 0 && random(5) == 0 {
                expr.push('|');
            }
            expr += &format!("(?:{}){}", atoms[random(atoms.len())], repeats[random(repeats.len())]);
        }
        let Ok(re) = compile(&expr) else {
            continue;
        };
        let prog = Program::new(&syntax::parse(&expr, flags::PERL).unwrap());
        for _ in 0..30 {
            let s: String = (0..random(7)).map(|_| alphabet[random(alphabet.len())]).collect();
            // The `regex` crate also finds `\B` inside a multi-byte char, unlike Go.
            if expr.contains(r"\B") && !s.is_ascii() {
                continue;
            }
            let expected = re.is_match(&s);
            assert_eq!(prog.is_match(&s), expected, "{expr:?} {s:?}");
            checked += 1;
            matched += usize::from(expected);
        }
    }
    assert!(checked > 50_000 && matched > 10_000 && checked - matched > 10_000, "{matched}/{checked}");
}

/// The expectations are the results of Go's `regexp.MatchString`.
#[test]
fn matches_word_boundaries_like_go() {
    let f = |expr: &str, s: &str, expected: bool| {
        let prog = Program::new(&syntax::parse(expr, flags::PERL).unwrap());
        assert_eq!(prog.is_match(s), expected, "{expr:?} {s:?}");
    };
    f(r"(?:\B)(?:(?i:k))?(?:\PL)*?", "kékÉ_", false);
    f(r"\B", "é", true);
    f(r"\B", "aé", true);
    f(r"\B", "kékÉ_", false);
    f(r"a\Bb", "ab", true);
}
