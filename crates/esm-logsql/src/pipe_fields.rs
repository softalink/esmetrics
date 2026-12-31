//! Lists of fields, and the pipes which consist of them.
use esm_runtime::gofmt::quote;

use crate::filter::Filter;
use crate::lexer::Lexer;
use crate::numbers::try_parse_duration;
use crate::parse_filter::parse_filter;
use crate::pipe::{ConditionalText, Pipe};
use crate::prefixfilter::{is_wildcard_filter, match_all};
use crate::{Result, quote as q};

const MSG_FIELD: &str = "_msg";

fn canonical(name: String) -> String {
    if name.is_empty() { MSG_FIELD.to_owned() } else { name }
}

/// `parseFieldName`.
pub(crate) fn parse_name(lex: &mut Lexer) -> Result<String> {
    lex.next_compound_token().map(canonical)
}

/// `parseFieldFilter`: a name or a prefix with `*`.
fn parse_field_filter(lex: &mut Lexer) -> Result<String> {
    if lex.skip(&["*"]) {
        return Ok("*".to_owned());
    }
    let mut name = parse_name(lex)?;
    if !lex.is_skipped_space && lex.skip(&["*"]) {
        name.push('*');
    }
    Ok(name)
}

pub(crate) fn parse_filters_in_parens(lex: &mut Lexer) -> Result<Vec<String>> {
    if !lex.is_keyword(&["("]) {
        return Err("missing `(`".to_owned());
    }
    let mut fields = Vec::new();
    loop {
        lex.next_token();
        if lex.skip(&[")"]) {
            return Ok(fields);
        }
        if lex.is_keyword(&[","]) {
            return Err("unexpected `,`".to_owned());
        }
        fields.push(parse_field_filter(lex)?);
        if lex.skip(&[")"]) {
            return Ok(fields);
        }
        if !lex.is_keyword(&[","]) {
            return Err(format!("unexpected token: {}; expecting ',' or ')'", quote(&lex.token)));
        }
    }
}

fn check_names(names: Vec<String>) -> Result<Vec<String>> {
    match names.iter().find(|n| is_wildcard_filter(n)) {
        Some(n) => Err(format!("the field name {} cannot end with '*'", quote(n))),
        None => Ok(names),
    }
}

pub(crate) fn parse_names_in_parens(lex: &mut Lexer) -> Result<Vec<String>> {
    check_names(parse_filters_in_parens(lex)?)
}

pub(crate) fn parse_comma_separated_filters(lex: &mut Lexer) -> Result<Vec<String>> {
    let mut fields = Vec::new();
    loop {
        fields.push(parse_field_filter(lex).map_err(|e| format!("cannot parse field name: {e}"))?);
        if !lex.skip(&[","]) {
            return Ok(fields);
        }
    }
}

pub(crate) fn parse_comma_separated_names(lex: &mut Lexer) -> Result<Vec<String>> {
    check_names(parse_comma_separated_filters(lex)?)
}

/// `parseFieldNameWithOptionalParens`.
pub(crate) fn parse_name_with_optional_parens(lex: &mut Lexer) -> Result<String> {
    let has_parens = lex.skip(&["("]);
    let name = parse_name(lex)?;
    if has_parens && !lex.skip(&[")"]) {
        return Err(format!("missing ')' after '{}'", q::token(&name)));
    }
    Ok(name)
}

/// `parseIfFilter` if there is a condition; `keywords` start it.
pub(crate) fn parse_condition(lex: &mut Lexer, keywords: &[&str]) -> Result<Option<Filter>> {
    if !lex.skip(keywords) {
        return Ok(None);
    }
    if !lex.skip(&["("]) {
        return Err(format!("unexpected token {} after 'if'; expecting '('", quote(&lex.token)));
    }
    if lex.skip(&[")"]) {
        return Ok(Some(Filter::Noop));
    }
    let filter = parse_filter(lex).map_err(|e| format!("cannot parse 'if' filter: {e}"))?;
    lex.skip(&[";"]);
    if !lex.skip(&[")"]) {
        return Err(format!("unexpected token {} after 'if' filter; expecting ')'", quote(&lex.token)));
    }
    Ok(Some(filter))
}

/// ` <keyword> name`, unless it is the default field.
pub(crate) fn unless_msg(keyword: &str, name: &str) -> String {
    if name == MSG_FIELD { String::new() } else { format!(" {keyword} {}", q::token(name)) }
}

/// An optional ` keep_original_fields` or ` skip_empty_results`.
pub(crate) fn parse_result_flags(lex: &mut Lexer) -> &'static str {
    if lex.skip(&["keep_original_fields"]) {
        " keep_original_fields"
    } else if lex.skip(&["skip_empty_results"]) {
        " skip_empty_results"
    } else {
        ""
    }
}

pub(crate) fn parse_coalesce(lex: &mut Lexer) -> Result<Pipe> {
    let fields = parse_filters_in_parens(lex).map_err(|e| format!("cannot parse field names: {e}"))?;
    if fields.is_empty() {
        return Err("coalesce requires at least one field name".to_owned());
    }
    let mut s = format!("coalesce({})", q::field_filters(&fields));
    if lex.skip(&["default"]) {
        let v = lex.next_compound_token().map_err(|e| format!("cannot parse default value: {e}"))?;
        if !v.is_empty() {
            s += &format!(" default {}", q::token(&v));
        }
    }
    if lex.skip(&["as"]) {
        let name = parse_name(lex).map_err(|e| format!("cannot parse result field name: {e}"))?;
        s += &unless_msg("as", &name);
    }
    Ok(Pipe::text(s))
}

/// The comma-separated `src as dst` of `copy` and `rename`.
pub(crate) fn parse_pairs(lex: &mut Lexer, expected: &str) -> Result<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    loop {
        let src = parse_field_filter(lex).map_err(|e| format!("cannot parse src field name: {e}"))?;
        lex.skip(&["as"]);
        let dst = parse_field_filter(lex).map_err(|e| format!("cannot parse dst field name: {e}"))?;
        pairs.push((src, dst));
        if lex.is_query_part_trailer() {
            return Ok(pairs);
        }
        if !lex.skip(&[","]) {
            return Err(format!("unexpected token: {}; expecting {expected}", quote(&lex.token)));
        }
    }
}

/// `func(field) as result`; `error_name` is the name of the function in errors.
pub(crate) fn parse_field_func(lex: &mut Lexer, func: &str, error_name: &str) -> Result<Pipe> {
    let name = parse_name_with_optional_parens(lex)
        .map_err(|e| format!("cannot parse field name for '{error_name}' pipe: {e}"))?;
    let name = q::token(&name);
    lex.skip(&["as"]);
    let mut result = MSG_FIELD.to_owned();
    if !lex.is_query_part_trailer() {
        result = parse_name(lex).map_err(|e| format!("cannot parse result field after '{error_name}({name})': {e}"))?;
    }
    Ok(Pipe::text(format!("{func}({name}){}", unless_msg("as", &result))))
}

pub(crate) fn parse_pack(lex: &mut Lexer, pipe: &str) -> Result<Pipe> {
    let mut s = pipe.to_owned();
    if lex.skip(&["fields"]) {
        let fields = parse_filters_in_parens(lex).map_err(|e| format!("cannot parse fields: {e}"))?;
        if !match_all(&fields) && !fields.is_empty() {
            s += &format!(" fields ({})", q::field_filters(&fields));
        }
    }
    lex.skip(&["as"]);
    if !lex.is_query_part_trailer() {
        let result = parse_name(lex).map_err(|e| format!("cannot parse result field for '{pipe}': {e}"))?;
        s += &unless_msg("as", &result);
    }
    Ok(Pipe::text(s))
}

pub(crate) fn parse_set_stream_fields(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let fields = parse_comma_separated_filters(lex)?;
    let tail = format!(" {}", q::field_filters(&fields));
    Ok(Pipe::Text(ConditionalText { head: "set_stream_fields", condition, tail }))
}

pub(crate) fn parse_unroll(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    lex.skip(&["by"]);
    let fields = if lex.is_keyword(&["("]) {
        parse_names_in_parens(lex).map_err(|e| format!("cannot parse 'by(...)': {e}"))?
    } else {
        parse_comma_separated_names(lex).map_err(|e| format!("cannot parse 'by ...': {e}"))?
    };
    if fields.is_empty() {
        return Err("'by(...)' at 'unroll' must contain at least a single field".to_owned());
    }
    let tail = format!(" by ({})", q::field_names(&fields));
    Ok(Pipe::Text(ConditionalText { head: "unroll", condition, tail }))
}

/// The optional ` from field` of the `unpack_*` pipes. `next` are the keywords which may follow it.
fn parse_unpack_from(lex: &mut Lexer, next: &[&str]) -> Result<String> {
    if lex.is_keyword(next) || lex.is_query_part_trailer() {
        return Ok(String::new());
    }
    lex.skip(&["from"]);
    let name = parse_name(lex).map_err(|e| format!("cannot parse 'from' field name: {e}"))?;
    Ok(unless_msg("from", &name))
}

fn parse_unpack_fields(lex: &mut Lexer) -> Result<Vec<String>> {
    let mut fields = Vec::new();
    if lex.skip(&["fields"]) {
        fields = parse_filters_in_parens(lex).map_err(|e| format!("cannot parse 'fields': {e}"))?;
    }
    if fields.is_empty() {
        fields.push("*".to_owned());
    }
    Ok(fields)
}

fn parse_result_prefix(lex: &mut Lexer) -> Result<String> {
    if !lex.skip(&["result_prefix"]) {
        return Ok(String::new());
    }
    let p = lex.next_compound_token().map_err(|e| format!("cannot parse 'result_prefix': {e}"))?;
    Ok(if p.is_empty() { p } else { format!(" result_prefix {}", q::token(&p)) })
}

fn fields_text(fields: &[String]) -> String {
    if match_all(fields) { String::new() } else { format!(" fields ({})", q::field_filters(fields)) }
}

pub(crate) fn parse_unpack_json(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let next = ["fields", "preserve_keys", "result_prefix", "keep_original_fields", "skip_empty_results"];
    let mut tail = parse_unpack_from(lex, &next)?;
    let fields = parse_unpack_fields(lex)?;
    tail += &fields_text(&fields);
    if lex.skip(&["preserve_keys"]) {
        let keys = parse_names_in_parens(lex).map_err(|e| format!("cannot parse 'preserve_keys': {e}"))?;
        if !keys.is_empty() {
            tail += &format!(" preserve_keys ({})", q::field_names(&keys));
        }
    }
    tail += &parse_result_prefix(lex)?;
    tail += parse_result_flags(lex);
    Ok(Pipe::UnpackJson { text: ConditionalText { head: "unpack_json", condition, tail }, fields })
}

pub(crate) fn parse_unpack_logfmt(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let next = ["fields", "result_prefix", "keep_original_fields", "skip_empty_results"];
    let mut tail = parse_unpack_from(lex, &next)?;
    tail += &fields_text(&parse_unpack_fields(lex)?);
    tail += &parse_result_prefix(lex)?;
    tail += parse_result_flags(lex);
    Ok(Pipe::Text(ConditionalText { head: "unpack_logfmt", condition, tail }))
}

pub(crate) fn parse_unpack_syslog(lex: &mut Lexer) -> Result<Pipe> {
    let condition = parse_condition(lex, &["if"])?;
    let mut tail = parse_unpack_from(lex, &["offset", "result_prefix", "keep_original_fields"])?;
    if lex.skip(&["offset"]) {
        let s = lex.next_compound_token().map_err(|e| format!("cannot read 'offset': {e}"))?;
        if try_parse_duration(&s).is_none() {
            return Err(format!("cannot parse 'offset' from {}", quote(&s)));
        }
        tail += &format!(" offset {s}");
    }
    tail += &parse_result_prefix(lex)?;
    if lex.skip(&["keep_original_fields"]) {
        tail += " keep_original_fields";
    }
    Ok(Pipe::Text(ConditionalText { head: "unpack_syslog", condition, tail }))
}

pub(crate) fn parse_unpack_words(lex: &mut Lexer) -> Result<Pipe> {
    let mut src = MSG_FIELD.to_owned();
    if !lex.is_keyword(&["drop_duplicates", "as"]) && !lex.is_query_part_trailer() {
        lex.skip(&["from"]);
        src = parse_name(lex).map_err(|e| format!("cannot parse srcField name: {e}"))?;
    }
    let mut s = format!("unpack_words{}", unless_msg("from", &src));
    if !lex.is_keyword(&["drop_duplicates"]) && !lex.is_query_part_trailer() {
        lex.skip(&["as"]);
        let dst = parse_name(lex).map_err(|e| format!("cannot parse dstField name: {e}"))?;
        if dst != src {
            s += &format!(" as {}", q::token(&dst));
        }
    }
    if lex.skip(&["drop_duplicates"]) {
        s += " drop_duplicates";
    }
    Ok(Pipe::text(s))
}
