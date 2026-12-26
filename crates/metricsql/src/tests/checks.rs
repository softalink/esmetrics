//! The bodies of the table-driven tests of the Go module (the closures `f`, `same`, `another`).
use crate::duration::{duration_value, positive_duration_value};
use crate::functions::is_aggr_func_modifier;
use crate::ident::{append_escaped_ident, append_quoted_ident, scan_ident, unescape_ident};
use crate::lexer::{Lexer, is_eof};
use crate::number::{is_special_integer_prefix, parse_positive_number, scan_num_multiplier, scan_positive_number};
use crate::operators::{
    is_binary_op, is_binary_op_bool_modifier, is_binary_op_group_modifier, is_binary_op_join_modifier,
};
use crate::regexp_cache::{RegexpCache, RegexpCacheValue};

pub(super) use super::checks_parser::*;

pub(super) fn check_is_aggr_func_modifier_success(s: &str) {
    assert!(is_aggr_func_modifier(s), "expecting valid funcModifier: {s:?}");
}

pub(super) fn check_is_aggr_func_modifier_error(s: &str) {
    assert!(!is_aggr_func_modifier(s), "unexpected valid funcModifier: {s:?}");
}

pub(super) fn check_is_binary_op_success(s: &str) {
    assert!(is_binary_op(s), "expecting valid binaryOp: {s:?}");
}

pub(super) fn check_is_binary_op_error(s: &str) {
    assert!(!is_binary_op(s), "unexpected valid binaryOp: {s:?}");
}

pub(super) fn check_is_binary_op_group_modifier_success(s: &str) {
    assert!(is_binary_op_group_modifier(s), "expecting valid binaryOpGroupModifier: {s:?}");
}

pub(super) fn check_is_binary_op_group_modifier_error(s: &str) {
    assert!(!is_binary_op_group_modifier(s), "unexpected valid binaryOpGroupModifier: {s:?}");
}

pub(super) fn check_is_binary_op_join_modifier_success(s: &str) {
    assert!(is_binary_op_join_modifier(s), "expecting valid binaryOpJoinModifier: {s:?}");
}

pub(super) fn check_is_binary_op_join_modifier_error(s: &str) {
    assert!(!is_binary_op_join_modifier(s), "unexpected valid binaryOpJoinModifier: {s:?}");
}

pub(super) fn check_is_binary_op_bool_modifier_success(s: &str) {
    assert!(is_binary_op_bool_modifier(s), "expecting valid binaryOpBoolModifier: {s:?}");
}

pub(super) fn check_is_binary_op_bool_modifier_error(s: &str) {
    assert!(!is_binary_op_bool_modifier(s), "unexpected valid binaryOpBoolModifier: {s:?}");
}

pub(super) fn check_scan_num_multiplier(s: &str, len_expected: usize) {
    assert_eq!(scan_num_multiplier(s), len_expected, "scan_num_multiplier({s:?})");
}

pub(super) fn check_scan_positive_number_success(s: &str, expected: &str) {
    let ns = scan_positive_number(s).unwrap_or_else(|err| panic!("scan_positive_number({s:?}): {err}"));
    assert_eq!(ns, expected, "unexpected number scanned from {s:?}");
}

pub(super) fn check_scan_positive_number_failure(s: &str) {
    let result = scan_positive_number(s);
    assert!(result.is_err(), "expecting non-nil error in scan_positive_number({s:?}); got {result:?}");
}

pub(super) fn check_parse_positive_number_success(s: &str, expected: f64) {
    let v = parse_positive_number(s).unwrap_or_else(|err| panic!("parse_positive_number({s:?}): {err}"));
    if v.is_nan() {
        assert!(expected.is_nan(), "parse_positive_number({s:?}); got {v}; want {expected}");
    } else {
        assert_eq!(v, expected, "parse_positive_number({s:?})");
    }
}

pub(super) fn check_parse_positive_number_failure(s: &str) {
    let result = parse_positive_number(s);
    assert!(result.is_err(), "expecting non-nil error in parse_positive_number({s:?}); got {result:?}");
}

pub(super) fn check_is_special_integer_prefix(s: &str, expected: bool) {
    assert_eq!(is_special_integer_prefix(s), expected, "is_special_integer_prefix({s:?})");
}

pub(super) fn check_unescape_ident(s: &str, expected: &str) {
    assert_eq!(unescape_ident(s), expected, "unescape_ident({s:?})");
}

pub(super) fn check_append_escaped_ident(s: &str, expected: &str) {
    let mut result = String::new();
    append_escaped_ident(&mut result, s);
    assert_eq!(result, expected, "append_escaped_ident({s:?})");
}

pub(super) fn check_append_quoted_ident(s: &str, expected: &str) {
    let mut result = String::new();
    append_quoted_ident(&mut result, s);
    assert_eq!(result, expected, "append_quoted_ident({s:?})");
}

pub(super) fn check_scan_ident(s: &str, expected: &str) {
    assert_eq!(scan_ident(s), expected, "scan_ident({s:?})");
}

pub(super) fn check_lexer_success(s: &str, expected_tokens: &[&str]) {
    let mut lex = Lexer::new(s);
    let mut tokens = Vec::new();
    loop {
        lex.next().unwrap_or_else(|err| panic!("unexpected error for {s:?}: {err}"));
        if is_eof(&lex.token) {
            break;
        }
        tokens.push(lex.token.clone());
    }
    assert_eq!(tokens, expected_tokens, "unexpected tokens for {s:?}");
}

pub(super) fn check_lexer_error(s: &str) {
    let mut lex = Lexer::new(s);
    while lex.next().is_ok() {
        assert!(!is_eof(&lex.token), "expecting error during parse of {s:?}");
    }
    // Try calling next again. It must return error.
    assert!(lex.next().is_err(), "expecting non-nil error for {s:?}");
}

pub(super) fn check_positive_duration_success(s: &str, step: i64, expected: i64) {
    let d = positive_duration_value(s, step).unwrap_or_else(|err| panic!("unexpected error for {s:?}: {err}"));
    assert_eq!(d, expected, "unexpected duration for {s:?}");
}

/// Go also checks that the returned duration is zero, which `Result` makes unrepresentable.
pub(super) fn check_positive_duration_error(s: &str) {
    assert!(positive_duration_value(s, 42).is_err(), "expecting non-nil error for duration {s:?}");
}

pub(super) fn check_duration_success(s: &str, step: i64, expected: i64) {
    let d = duration_value(s, step).unwrap_or_else(|err| panic!("unexpected error for {s:?}: {err}"));
    assert_eq!(d, expected, "unexpected duration for {s:?}");
}

/// Go also checks that the returned duration is zero, which `Result` makes unrepresentable.
pub(super) fn check_duration_error(s: &str) {
    assert!(duration_value(s, 42).is_err(), "expecting non-nil error for duration {s:?}");
}

pub(super) fn check_regexp_cache(max_chars: usize, regexps: &[&str], entries: usize, chars: usize) {
    let rc = RegexpCache::new(max_chars);
    for re in regexps {
        let rcv = std::sync::Arc::new(RegexpCacheValue::compile(re));
        rc.put(re, std::sync::Arc::clone(&rcv));
        let rcv1 = rc.get(re).expect("missing entry");
        assert!(std::sync::Arc::ptr_eq(&rcv1, &rcv), "unexpected result for regexp {re:?}");
    }
    assert_eq!(rc.requests(), regexps.len() as u64, "unexpected number of requests");
    assert_eq!(rc.misses(), 0, "unexpected number of misses");
    assert!(rc.get("non-existing-regexp").is_none(), "expecting nil entry");
    assert_eq!(rc.misses(), 1, "unexpected number of misses");
    assert_eq!(rc.len(), entries, "unexpected number of entries for {regexps:?}");
    assert_eq!(rc.chars_current(), chars, "unexpected charsCurrent for {regexps:?}");
}
