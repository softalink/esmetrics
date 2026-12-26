use super::lexer::{Lexer, append_escaped_ident as append_escaped, scan_string};
use super::{parse, quote_string as quoted};
use crate::testdata::{rows, str, strings};

#[test]
fn scan_string_success() {
    for row in rows("TestScanStringSuccess", "f", 10) {
        let (s, expected) = (str(&row[0]), str(&row[1]));
        let result = scan_string(s.as_bytes()).unwrap_or_else(|e| panic!("unexpected error in scan_string({s}): {e}"));
        assert_eq!(result, expected.as_bytes(), "unexpected string scanned from {s}");
        assert!(s.as_bytes().starts_with(result), "invalid prefix for scanned string {s}");
    }
}

#[test]
fn scan_string_failure() {
    for row in rows("TestScanStringFailure", "f", 3) {
        let s = str(&row[0]);
        assert!(scan_string(s.as_bytes()).is_err(), "expecting non-nil error for scan_string({s})");
    }
}

#[test]
fn lexer_success() {
    for row in rows("TestLexerSuccess", "f", 26) {
        let s = str(&row[0]);
        let mut lex = Lexer::new(s.as_bytes());
        let mut tokens = Vec::new();
        loop {
            lex.next_token().unwrap_or_else(|e| panic!("unexpected error: {e}"));
            if lex.token.is_empty() {
                break;
            }
            tokens.push(String::from_utf8(lex.token.to_vec()).expect("token"));
        }
        assert_eq!(tokens, strings(&row[1]), "unexpected tokens for {s}");
    }
}

#[test]
fn lexer_error() {
    for row in rows("TestLexerError", "f", 15) {
        let s = str(&row[0]);
        let mut lex = Lexer::new(s.as_bytes());
        loop {
            if let Err(e) = lex.next_token() {
                // Make sure next_token consistently returns the error.
                let again = lex.next_token().expect_err("expecting the same error");
                assert_eq!(again.to_string(), format!("{e:#}"));
                break;
            }
            assert!(!lex.token.is_empty(), "expecting non-nil error when parsing {s:?}");
        }
    }
}

#[test]
fn append_escaped_ident() {
    for row in rows("TestAppendEscapedIdent", "f", 4) {
        let mut result = String::new();
        append_escaped(&mut result, str(&row[0]).as_bytes());
        assert_eq!(result, str(&row[1]));
    }
}

#[test]
fn quote_string() {
    for row in rows("TestQuoteString", "f", 3) {
        assert_eq!(quoted(str(&row[0])), str(&row[1]));
    }
}

#[test]
fn parse_success() {
    let check = |s: &str, expected: &str| {
        let expr = parse(s).unwrap_or_else(|e| panic!("unexpected error when parsing {s}: {e}"));
        assert_eq!(expr.to_string(), expected, "unexpected result when marshaling {s}");
    };
    for row in rows("TestParseSuccess", "another", 21) {
        check(str(&row[0]), str(&row[1]));
    }
    for row in rows("TestParseSuccess", "same", 20) {
        check(str(&row[0]), str(&row[0]));
    }
}

#[test]
fn parse_failure() {
    for row in rows("TestParseFailure", "f", 18) {
        let s = str(&row[0]);
        assert!(parse(s).is_err(), "expecting error when parsing {s}");
    }
}

#[test]
fn deep_expressions_are_rejected() {
    let nested = format!("{}a{}", "f(".repeat(10_000), ")".repeat(10_000));
    assert!(parse(&nested).is_err());
    let chained = format!("a{}", "|f".repeat(10_000));
    assert!(parse(&chained).is_err());
}

#[test]
fn chains_on_nested_calls_count_to_the_depth() {
    // The tree of these is as deep as all their chains together.
    let chain = "|f".repeat(300);
    let query = format!("f(f(a{chain}){chain}){chain}");
    let err = parse(&query).expect_err("too deep");
    assert!(err.to_string().contains("too deeply nested expression"), "{err}");
    assert!(parse(&format!("f(a{chain}){}", "|f".repeat(100))).is_ok());
}
