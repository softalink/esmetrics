//! The pipes of which only the text is kept.
use esm_runtime::gofmt::quote;
use esm_util::regexutil::syntax::{self, Op, Regexp};

use crate::lexer::Lexer;
use crate::numbers::{NSECS_PER_HOUR, duration_string, parse_uint, try_parse_duration};
use crate::parse_filter::{parse_filter, parse_number};
use crate::parse_time::parse_duration;
use crate::pattern::{check_extract_pattern, check_format_pattern};
use crate::pipe::{ConditionalText, Pipe};
use crate::pipe_fields::{
    parse_condition, parse_name, parse_name_with_optional_parens, parse_result_flags, unless_msg,
};
use crate::pipe_sort::parse_limit;
use crate::{Result, quote as q};

pub(crate) fn parse_filter_pipe(lex: &mut Lexer) -> Result<Pipe> {
    parse_filter(lex).map(Pipe::Filter).map_err(|e| format!("cannot parse 'filter': {e}"))
}

/// An optional ` as name`, where `as` may be omitted; `default` isn't printed.
fn parse_result_name(lex: &mut Lexer, pipe: &str, default: &str) -> Result<String> {
    if !lex.skip(&["as"]) && lex.is_query_part_trailer() {
        return Ok(String::new());
    }
    let name = parse_name(lex).map_err(|e| format!("cannot parse result name for '{pipe}': {e}"))?;
    Ok(if name == default { String::new() } else { format!(" as {}", q::token(&name)) })
}

pub(crate) fn parse_blocks_count(lex: &mut Lexer) -> Result<Pipe> {
    Ok(Pipe::text(format!("blocks_count{}", parse_result_name(lex, "blocks_count", "blocks_count")?)))
}

pub(crate) fn parse_collapse_nums(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let mut tail = String::new();
    if lex.skip(&["at"]) {
        let name = parse_name(lex).map_err(|e| format!("cannot parse 'at' field after 'collapse_nums': {e}"))?;
        tail = unless_msg("at", &name);
    }
    if lex.skip(&["prettify"]) {
        tail += " prettify";
    }
    Ok(Pipe::Text(ConditionalText { head: "collapse_nums", condition, tail }))
}

pub(crate) fn parse_decolorize(lex: &mut Lexer) -> Result<Pipe> {
    let mut s = "decolorize".to_owned();
    if !lex.is_query_part_trailer() {
        let name = parse_name(lex).map_err(|e| format!("cannot parse field name after 'decolorize': {e}"))?;
        if name != "_msg" {
            s += &format!(" {}", q::token(&name));
        }
    }
    Ok(Pipe::text(s))
}

/// The optional ` from field` of `extract` and `extract_regexp`, and the flags.
fn parse_extract_tail(lex: &mut Lexer, pattern: &str) -> Result<String> {
    let mut tail = format!(" {}", q::token(pattern));
    if lex.skip(&["from"]) {
        let name = parse_name(lex).map_err(|e| format!("cannot parse 'from' field name: {e}"))?;
        tail += &unless_msg("from", &name);
    }
    Ok(tail + parse_result_flags(lex))
}

pub(crate) fn parse_extract(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let pattern = lex.next_compound_token().map_err(|e| format!("cannot read 'pattern': {e}"))?;
    check_extract_pattern(&pattern).map_err(|e| format!("cannot parse 'pattern' {}: {e}", quote(&pattern)))?;
    let tail = parse_extract_tail(lex, &pattern)?;
    Ok(Pipe::Text(ConditionalText { head: "extract", condition, tail }))
}

/// `regexpCompile`: dots match line breaks.
fn parse_regexp(s: &str) -> Result<Regexp> {
    syntax::parse(&format!("(?s)(?:{s})"), syntax::flags::PERL).map_err(|e| e.to_string())
}

fn has_named_group(re: &Regexp) -> bool {
    (re.op == Op::Capture && !re.name.is_empty()) || re.sub.iter().any(has_named_group)
}

pub(crate) fn parse_extract_regexp(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let pattern = lex.next_compound_token().map_err(|e| format!("cannot read 'pattern': {e}"))?;
    let re = parse_regexp(&pattern).map_err(|e| format!("cannot parse 'pattern' {}: {e}", quote(&pattern)))?;
    if !has_named_group(&re) {
        return Err(format!(
            "the 'pattern' {} must contain at least a single named group in the form (?P<group_name>...)",
            quote(&pattern)
        ));
    }
    let tail = parse_extract_tail(lex, &pattern)?;
    Ok(Pipe::Text(ConditionalText { head: "extract_regexp", condition, tail }))
}

pub(crate) fn parse_facets(lex: &mut Lexer) -> Result<Pipe> {
    let mut s = "facets".to_owned();
    if q::is_number_prefix(&lex.token) {
        let (n, text) = parse_number(lex).map_err(|e| format!("cannot parse N in 'facets': {e}"))?;
        if n < 1.0 {
            return Err(format!("value N in 'facets {text}' must be integer bigger than 0"));
        }
        if n as u64 != 10 {
            s += &format!(" {}", n as u64);
        }
    }
    // The name in the query, the name in the error, the default and the value.
    let mut limits =
        [("max_values_per_field", "max_value_per_field", 1000, 1000), ("max_value_len", "max_value_len", 128, 128)];
    let mut keep_const_fields = false;
    loop {
        if let Some((name, error_name, _, value)) = limits.iter_mut().find(|l| lex.is_keyword(&[l.0])) {
            lex.next_token();
            let (n, text) = parse_number(lex).map_err(|e| format!("cannot parse {name}: {e}"))?;
            if n < 1.0 {
                return Err(format!("{error_name} must be integer bigger than 0; got {text}"));
            }
            *value = n as u64;
        } else if lex.skip(&["keep_const_fields"]) {
            keep_const_fields = true;
        } else {
            break;
        }
    }
    for (name, _, default, value) in limits {
        if value != default {
            s += &format!(" {name} {value}");
        }
    }
    if keep_const_fields {
        s += " keep_const_fields";
    }
    Ok(Pipe::text(s))
}

/// An optional ` filter value`.
fn parse_filter_arg(lex: &mut Lexer, error: &str) -> Result<String> {
    if !lex.skip(&["filter"]) {
        return Ok(String::new());
    }
    let s = lex.next_compound_token().map_err(|e| format!("cannot parse filter {error}: {e}"))?;
    Ok(if s.is_empty() { s } else { format!(" filter {}", q::token(&s)) })
}

fn limit_text(limit: u64) -> String {
    if limit > 0 { format!(" limit {limit}") } else { String::new() }
}

pub(crate) fn parse_field_names(lex: &mut Lexer) -> Result<Pipe> {
    let filter = parse_filter_arg(lex, "inside 'field_names' pipe")?;
    Ok(Pipe::text(format!("field_names{filter}{}", parse_result_name(lex, "field_names", "name")?)))
}

pub(crate) fn parse_field_values(lex: &mut Lexer) -> Result<Pipe> {
    let name =
        parse_name_with_optional_parens(lex).map_err(|e| format!("cannot parse field name for 'field_values': {e}"))?;
    let filter = parse_filter_arg(lex, "for 'field_values'")?;
    let limit = parse_limit(lex)?;
    Ok(Pipe::text(format!("field_values {}{filter}{}", q::token(&name), limit_text(limit))))
}

pub(crate) fn parse_format(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let format_str = lex.next_compound_token().map_err(|e| format!("cannot read 'format': {e}"))?;
    check_format_pattern(&format_str)?;
    let mut result_field = "_msg".to_owned();
    if lex.skip(&["as"]) {
        result_field = parse_name(lex)
            .map_err(|e| format!("cannot parse result field after 'format {} as': {e}", quote(&format_str)))?;
    }
    let tail = format!(" {}{}{}", q::token(&format_str), unless_msg("as", &result_field), parse_result_flags(lex));
    Ok(Pipe::Format { text: ConditionalText { head: "format", condition, tail }, result_field })
}

pub(crate) fn parse_generate_sequence(lex: &mut Lexer) -> Result<Pipe> {
    if !q::is_number_prefix(&lex.token) {
        return Err(format!(
            "expecting the number of items to generate in 'generate_sequence' pipe; got {}",
            quote(&lex.token)
        ));
    }
    let (n, s) = parse_number(lex).map_err(|e| format!("cannot parse N in 'generate_sequence': {e}"))?;
    if n < 1.0 {
        return Err(format!("value N in 'generate_sequence {s}' must be integer bigger than 0"));
    }
    Ok(Pipe::text(format!("generate_sequence {}", n as u64)))
}

pub(crate) fn parse_json_array_concat(lex: &mut Lexer) -> Result<Pipe> {
    let mut s = "json_array_concat".to_owned();
    if !lex.is_query_part_trailer() && !lex.is_keyword(&["from", "as"]) {
        let delimiter =
            lex.next_compound_token().map_err(|e| format!("cannot parse delimiter for 'json_array_concat': {e}"))?;
        if !delimiter.is_empty() {
            s += &format!(" {}", q::token(&delimiter));
        }
    }
    let mut from = "_msg".to_owned();
    if !lex.is_query_part_trailer() && !lex.is_keyword(&["as"]) {
        lex.skip(&["from"]);
        from = parse_name(lex).map_err(|e| format!("cannot parse 'from' field for 'json_array_concat': {e}"))?;
    }
    s += &unless_msg("from", &from);
    if !lex.is_query_part_trailer() {
        lex.skip(&["as"]);
        let result = parse_name(lex).map_err(|e| format!("cannot parse result field for 'json_array_concat': {e}"))?;
        if result != from {
            s += &format!(" as {}", q::token(&result));
        }
    }
    Ok(Pipe::text(s))
}

pub(crate) fn parse_replace(lex: &mut Lexer, is_regexp: bool) -> Result<Pipe> {
    let (head, old_name, new_name) =
        if is_regexp { ("replace_regexp", "reStr", "replacement") } else { ("replace", "oldSubstr", "newSubstr") };
    let condition = parse_condition(lex, &["if"])?;
    if !lex.skip(&["("]) {
        return Err(format!("missing '(' after '{head}'"));
    }
    let old = lex.next_compound_token().map_err(|e| format!("cannot parse {old_name} in '{head}': {e}"))?;
    let old_quoted = quote(&old);
    if is_regexp {
        parse_regexp(&old).map_err(|e| format!("cannot parse regexp {old_quoted} in '{head}': {e}"))?;
    }
    if !lex.skip(&[","]) {
        return Err(format!("missing ',' after '{head}({old_quoted}'"));
    }
    let new =
        lex.next_compound_token().map_err(|e| format!("cannot parse {new_name} in '{head}({old_quoted}': {e}"))?;
    let args = format!("{old_quoted}, {}", quote(&new));
    if !lex.skip(&[")"]) {
        return Err(format!("missing ')' after '{head}({args}'"));
    }
    let mut tail = format!(" ({}, {})", q::token(&old), q::token(&new));
    if lex.skip(&["at"]) {
        let name = parse_name(lex).map_err(|e| format!("cannot parse 'at' field after '{head}({args})': {e}"))?;
        tail += &unless_msg("at", &name);
    }
    tail += &limit_text(parse_limit(lex)?);
    Ok(Pipe::Text(ConditionalText { head, condition, tail }))
}

pub(crate) fn parse_sample(lex: &mut Lexer) -> Result<Pipe> {
    let s = lex.next_compound_token().map_err(|e| format!("cannot read 'sample': {e}"))?;
    let n = parse_uint(&s).map_err(|e| format!("cannot parse sample from {}: {e}", quote(&s)))?;
    if n == 0 {
        return Err("unexpected sample=0; it must be bigger than 0".to_owned());
    }
    Ok(Pipe::text(format!("sample {n}")))
}

pub(crate) fn parse_split(lex: &mut Lexer) -> Result<Pipe> {
    if lex.is_keyword(&["as", "from"]) {
        return Err(format!("missing split separator in front of {}", quote(&lex.token)));
    }
    let separator = lex.next_compound_token().map_err(|e| format!("cannot read split separator: {e}"))?;
    let mut src = "_msg".to_owned();
    if !lex.is_keyword(&["as"]) && !lex.is_query_part_trailer() {
        lex.skip(&["from"]);
        src = parse_name(lex).map_err(|e| format!("cannot parse srcField name: {e}"))?;
    }
    let mut s = format!("split {}{}", q::token(&separator), unless_msg("from", &src));
    if !lex.is_query_part_trailer() {
        lex.skip(&["as"]);
        let dst = parse_name(lex).map_err(|e| format!("cannot parse dstField name: {e}"))?;
        if dst != src {
            s += &format!(" as {}", q::token(&dst));
        }
    }
    Ok(Pipe::text(s))
}

pub(crate) fn parse_stream_context(lex: &mut Lexer) -> Result<Pipe> {
    const MAX_INT: f64 = i64::MAX as f64;
    let mut lines = [("before", None), ("after", None)];
    while let Some((name, value)) = lines.iter_mut().find(|(name, _)| lex.is_keyword(&[name])) {
        lex.next_token();
        let (n, s) = parse_number(lex).map_err(|e| format!("cannot parse '{name}' value in 'stream_context': {e}"))?;
        if n < 0.0 {
            return Err(format!("'{name}' value cannot be smaller than 0; got {}", quote(&s)));
        }
        if n > MAX_INT {
            let n = esm_runtime::gofmt::format_g(n);
            return Err(format!("'{name}' value cannot be bigger than {}; got {n}", i64::MAX));
        }
        *value = Some(n as i64);
    }
    if lines.iter().all(|(_, value)| value.is_none()) {
        return Err("missing 'before N' or 'after N' in 'stream_context'".to_owned());
    }
    let mut s = "stream_context".to_owned();
    for (name, value) in lines {
        if let Some(n) = value.filter(|n| *n > 0) {
            s += &format!(" {name} {n}");
        }
    }
    if lines.iter().all(|(_, value)| value.unwrap_or(0) == 0) {
        s += " after 0";
    }
    if lex.skip(&["time_window"]) {
        let token = lex.next_compound_token().map_err(|e| format!("cannot parse 'time_window': {e}"))?;
        let d = try_parse_duration(&token)
            .ok_or_else(|| format!("cannot parse 'time_window {token}'; it must contain valid duration"))?;
        if d != NSECS_PER_HOUR {
            s += &format!(" time_window {}", duration_string(d));
        }
    }
    Ok(Pipe::text(s))
}

pub(crate) fn parse_time_add(lex: &mut Lexer) -> Result<Pipe> {
    let (_, offset) = parse_duration(lex).map_err(|e| format!("cannot parse offset: {e}"))?;
    let mut s = format!("time_add {offset}");
    if lex.skip(&["at"]) {
        let name = parse_name(lex).map_err(|e| format!("cannot read field name: {e}"))?;
        if name != "_time" {
            s += &format!(" at {}", q::token(&name));
        }
    }
    Ok(Pipe::text(s))
}
