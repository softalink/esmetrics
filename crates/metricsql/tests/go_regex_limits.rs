//! Regexps must be accepted and rejected like in Go, without overflowing the stack. An overflow aborts the
//! whole process, so this test has its own binary.
use metricsql::{compile_regexp, compile_regexp_anchored, parse};

/// Half of the stack of the threads serving HTTP connections, since their other frames need space too.
/// The frames are bigger without optimizations.
const STACK_SIZE: usize = if cfg!(debug_assertions) { 2 << 20 } else { 1 << 20 };

fn on_connection_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(STACK_SIZE).spawn(f).unwrap().join().unwrap();
}

/// `ab|aab|aaab|...` has a nested tree after factoring out the common prefixes.
fn nested_prefixes(count: usize) -> String {
    (1..=count).map(|n| "a".repeat(n) + "b").collect::<Vec<_>>().join("|")
}

fn nested(open: &str, depth: usize) -> String {
    open.repeat(depth) + "b" + &")".repeat(depth)
}

#[test]
fn rejected_with_the_error_of_go() {
    on_connection_stack(|| {
        for (re, error) in [
            (nested_prefixes(1100), "expression nests too deeply"),
            (nested("(", 1001), "expression nests too deeply"),
            (format!("(?:{}){{1000}}", "a".repeat(3400)), "expression too large"),
            ("a{1001}".to_owned(), "invalid repeat count"),
        ] {
            let text = if error == "invalid repeat count" { "{1001}".to_owned() } else { format!("^(?:{re})$") };
            let expected = format!("error parsing regexp: {error}: `{text}`");
            assert_eq!(compile_regexp_anchored(&re).unwrap_err().to_string(), expected);
            for op in ["=~", "!~"] {
                let err = parse(&format!("foo{{a{op}'{re}'}}")).unwrap_err().to_string();
                assert!(err.contains(&expected), "{op} {error}: {}", &err[err.len().saturating_sub(200)..]);
            }
        }
    });
}

#[test]
fn trailing_unicode_class_is_rejected_with_the_error_of_go() {
    for re in [r"\p", r"a\P"] {
        let class = &re[re.len() - 2..];
        let expected = format!("error parsing regexp: invalid character class range: `{class}`");
        assert_eq!(compile_regexp(re).unwrap_err().to_string(), expected);
    }
}

#[test]
fn size_is_counted_after_factoring_common_prefixes() {
    let prefix = "a".repeat(3400);
    let re = format!("(?:{prefix}b[xy]|{prefix}c[xy]){{500}}");
    for op in ["=~", "!~"] {
        parse(&format!("foo{{a{op}'{re}'}}")).unwrap();
    }
}

#[test]
fn accepted_like_in_go() {
    on_connection_stack(|| {
        // Nested alternations and concatenations are merged, so they may be nested deeper than groups.
        let concatenated = "a".repeat(1000) + "b";
        for (re, matching) in [
            (nested("(", 300), "b"),
            (nested("(", 990), "b"),
            (nested("(?:a|", 300), "b"),
            (nested("(?:a|", 20_000), "b"),
            (nested("(?:a", 1000), &concatenated),
        ] {
            assert!(compile_regexp(&re).unwrap().is_match(matching));
            for op in ["=~", "!~"] {
                parse(&format!("foo{{a{op}'{re}'}}")).unwrap();
            }
        }
        // It exceeds the default size limit of the `regex` crate, but a filter is matched by the storage.
        parse(r"foo{a=~'\\pL{1000}'}").unwrap();
    });
}
