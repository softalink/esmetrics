//! Quoting of tokens in printed queries.
use esm_runtime::gofmt::quote;

use crate::lexer::{is_word, to_lower};
use crate::pipe::is_pipe_name;
use crate::pipe_math::is_math_func_name;
use crate::pipe_stats::is_stats_func_name;
use crate::prefixfilter::is_wildcard_filter;

const RESERVED_KEYWORDS: &[&str] = &[
    "",
    "and",
    "or",
    "not",
    "!",
    "(",
    ")",
    "{",
    "}",
    "=",
    "!=",
    "=~",
    "!~",
    ",",
    "|",
    ":",
    "*",
    "[",
    "]",
    "now",
    "offset",
    "-",
    "contains_all",
    "contains_any",
    "json_array_contains_any",
    "contains_common_case",
    "eq_field",
    "equals_common_case",
    "exact",
    "i",
    "in",
    "ipv4_range",
    "ipv6_range",
    "le_field",
    "len_range",
    "lt_field",
    "pattern_match",
    "pattern_match_full",
    "pattern_match_prefix",
    "pattern_match_suffix",
    "range",
    "re",
    "seq",
    "string_range",
    "value_type",
    "options",
    "if",
    "by",
    "as",
    "from",
];

fn need_quote(s: &str) -> bool {
    if !is_word(s) {
        return true;
    }
    let lower = to_lower(s);
    RESERVED_KEYWORDS.contains(&lower.as_str())
        || is_pipe_name(&lower)
        || is_stats_func_name(&lower)
        || is_math_func_name(&lower)
}

/// `quoteTokenIfNeeded`.
pub(crate) fn token(s: &str) -> String {
    if need_quote(s) { quote(s) } else { s.to_owned() }
}

/// `quoteStringTokenIfNeeded`, which also quotes what looks like a number.
pub(crate) fn string_token(s: &str) -> String {
    if is_number_prefix(s) || need_quote(s) { quote(s) } else { s.to_owned() }
}

/// `quoteFieldFilterIfNeeded`.
pub(crate) fn field_filter(s: &str) -> String {
    if !is_wildcard_filter(s) {
        return token(s);
    }
    let prefix = &s[..s.len() - 1];
    if prefix.is_empty() || !need_quote(prefix) { s.to_owned() } else { format!("{}*", quote(prefix)) }
}

/// `quoteFieldNameIfNeeded`: the prefix of a filter for the field `s`.
pub(crate) fn field_name_prefix(s: &str) -> String {
    if is_msg_field_name(s) { String::new() } else { format!("{}:", token(s)) }
}

pub(crate) fn field_names(names: &[String]) -> String {
    names.iter().map(|s| token(s)).collect::<Vec<_>>().join(", ")
}

pub(crate) fn field_filters(filters: &[String]) -> String {
    filters.iter().map(|s| field_filter(s)).collect::<Vec<_>>().join(", ")
}

pub(crate) fn is_msg_field_name(s: &str) -> bool {
    s.is_empty() || s == "_msg"
}

pub(crate) fn is_number_prefix(s: &str) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    if s.eq_ignore_ascii_case("inf") {
        return true;
    }
    s.strip_prefix('.').unwrap_or(s).starts_with(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::is_number_prefix;

    #[test]
    fn number_prefixes() {
        for s in ["1", "-1", "+1", ".5", "-.5", "inf", "+INF", "12abc"] {
            assert!(is_number_prefix(s), "{s}");
        }
        for s in ["", "-", "+", ".", "foo", "infx", "-foo", "in"] {
            assert!(!is_number_prefix(s), "{s}");
        }
    }
}
