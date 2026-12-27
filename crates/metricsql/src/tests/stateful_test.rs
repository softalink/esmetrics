//! The Go tests, which aren't plain tables.
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::lexer::{Lexer, is_eof};
use crate::regexp_cache::{RegexpCache, RegexpCacheValue};

#[test]
fn lexer_next_prev() {
    let mut lex = Lexer::new("foo bar baz");
    assert_eq!(lex.token, "");
    let next = |lex: &mut Lexer, want: &str| {
        lex.next().expect("unexpected error");
        assert_eq!(lex.token, want);
    };
    let prev = |lex: &mut Lexer, want: &str| {
        lex.prev();
        assert_eq!(lex.token, want);
    };
    next(&mut lex, "foo");

    // Rewind before the first item.
    prev(&mut lex, "");
    next(&mut lex, "foo");
    next(&mut lex, "bar");

    // Rewind to the first item.
    prev(&mut lex, "foo");
    next(&mut lex, "bar");
    next(&mut lex, "baz");

    // Go beyond the token stream.
    next(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
    prev(&mut lex, "baz");

    // Go multiple times lex.next() beyond token stream.
    next(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
    next(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
    prev(&mut lex, "");
    assert!(is_eof(&lex.token), "expecting eof");
}

fn run_regexp_cache(rc: &RegexpCache) -> Result<(), String> {
    for i in 0..10000 {
        let key = format!("foo|regexp-{i}");
        match rc.get(&key) {
            Some(rcv) => {
                let re = rcv.compiled(&key).map_err(|err| format!("unexpected error for key {key:?}: {err}"))?;
                if re.as_str() != key {
                    return Err(format!("unexpected regexp obtained for key {key:?}: {:?}", re.as_str()));
                }
            }
            None => rc.put(&key, Arc::new(RegexpCacheValue::compile(&key))),
        }
    }
    Ok(())
}

#[test]
fn regexp_cache_concurrent() {
    const THREADS: usize = 5;
    let max_chars = 1000;
    let rc = Arc::new(RegexpCache::new(max_chars));
    let (tx, rx) = mpsc::channel();
    for _ in 0..THREADS {
        let (rc, tx) = (Arc::clone(&rc), tx.clone());
        std::thread::spawn(move || tx.send(run_regexp_cache(&rc)));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    for _ in 0..THREADS {
        let result = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("timeout");
        result.expect("unexpected error");
    }
    let max_chars = max_chars + max_chars / 10;
    let chars = rc.chars_current();
    assert!(chars <= max_chars, "too many chars in the regexpCache; got {chars}; expected no more than {max_chars}");
}

/// Expectations were obtained from Go's `regexp` package.
#[test]
fn go_regexp_syntax() {
    let find = |re: &str, s: &str| {
        let re = crate::compile_regexp(re).unwrap_or_else(|err| panic!("cannot compile {re:?}: {err}"));
        re.find(s).map(|m| (m.start(), m.end()))
    };
    // Perl classes and word boundaries are ASCII only.
    assert_eq!(find(r"\d+", "٣42"), Some((2, 4)));
    assert_eq!(find(r"\w+", "é_a"), Some((2, 4)));
    assert_eq!(find(r"a\b", "aé"), Some((0, 1)));
    // A brace which doesn't start a repetition is a literal.
    assert_eq!(find("{.*}", "a{x}"), Some((1, 4)));
    assert_eq!(find("x{,3}", "x{,3}"), Some((0, 5)));
    // Set operators of `regex` are literals.
    assert_eq!(find(r"[[&&~~-]+", "a[&~-"), Some((1, 5)));
    assert_eq!(find(r"[^\d]+", "12ab3"), Some((2, 4)));
    assert_eq!(find(r"[[:alpha:]]+\012", "1ab\n"), Some((1, 4)));
    assert_eq!(find(r"\Q.+\E\<", "a.+<"), Some((1, 4)));
    // Flags are transparent for repetition operators.
    assert_eq!(find("(?)a", "a"), Some((0, 1)));
    assert_eq!(find("a(?i)*b", "aaAB"), Some((3, 4)));
    assert_eq!(find("a(?i)+?", "aaa"), Some((0, 1)));
    for re in ["a**", "a++", "a{2}{3}", r"\1", "x{1001}", "x{3,2}", "*a", "(?x)a", "(a", "a)", "[a", r"a\", r"\C"] {
        assert!(crate::compile_regexp(re).is_err(), "expecting an error for {re:?}");
    }
}

/// Expectations were obtained from Go, whose `math.Pow` differs from libm in the last bit, and whose
/// `Optimize` normalizes the expression by parsing it again.
#[test]
fn go_compatible_folding_and_optimizing() {
    let parse = |q: &str| crate::parse(q).expect("cannot parse");
    assert_eq!(parse("78e6^-6").to_string(), "4.4405052090407106e-48");
    assert_eq!(parse("2^9.522444552911937").to_string(), "735.4301704201533");
    assert_eq!(parse("53.4315258295924 atan2 -46.73388790854809").to_string(), "2.2894281026773022");
    assert_eq!(crate::optimize(&parse("1 / 0 + time")).to_string(), "Inf + time");
    assert_eq!(crate::optimize(&parse("(-1) ^ x")).to_string(), "0 - (1 ^ x)");
    // Go panics here; the expression is kept.
    assert_eq!(crate::optimize(&parse(r#""a" + b{}"#)).to_string(), r#""a" + b"#);
}

/// A hostile query must fail with an error: a stack overflow would abort the whole process.
#[test]
fn deeply_nested_queries() {
    let nested = |open: &str, close: &str, n: usize| format!("{}x{}", open.repeat(n), close.repeat(n));
    for q in [
        nested("(", ")", 100_000),
        nested("-", "", 100_000),
        nested("abs(", ")", 100_000),
        nested("a+", "", 100_000),
        nested("a^", "", 100_000),
        nested("WITH (x = 1) ", "", 100_000),
        format!("WITH (f(a) = a{}) {}", "+1".repeat(1000), nested("f(", ")", 100)),
        // Short, but expands to a huge tree. Go dies of a stack overflow on it.
        "with(f(x)=x+m,g(x)=f(f(f(f(x)))),h(x)=g(g(g(g(x)))),i(x)=h(h(h(h(x)))),j(x)=i(i(i(i(x)))),\
         k(x)=j(j(j(j(x)))))k(k(m))"
            .to_owned(),
    ] {
        assert!(crate::parse(&q).is_err(), "expecting an error for {}...", &q[..20]);
        // Prettify doesn't expand templates, so it only has to survive the query.
        let _ = crate::prettify(&q);
    }
    // The deepest accepted trees fit the stack of a test thread.
    for q in [nested("abs(", ")", 1900), nested("a+", "", 1900), nested("(", ")", 1900)] {
        let e = crate::parse(&q).expect("cannot parse");
        assert!(!e.to_string().is_empty());
        let optimized = crate::optimize(&e);
        assert!(!crate::is_likely_invalid(&optimized) && e == e.clone());
        assert!(!crate::prettify(&q).expect("cannot prettify").is_empty());
    }
}
