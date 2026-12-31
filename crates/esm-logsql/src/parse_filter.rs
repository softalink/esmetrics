//! The filter part of the parser in `parser.go`.
use esm_runtime::gofmt::quote;
use esm_util::regexutil::Regex;

use crate::filter::{FieldFilter, Filter};
use crate::lexer::Lexer;
use crate::numbers::{parse_math_number, parse_uint, try_parse_ipv4, try_parse_uint64};
use crate::parse_time::parse_time_filter;
use crate::query::{Query, check_field_name_of_results, parse_query_in_parens};
use crate::stream_filter::parse_stream_filter;
use crate::{Result, quote as q};

pub(crate) fn parse_filter(lex: &mut Lexer) -> Result<Filter> {
    if lex.is_query_part_trailer() {
        return Err("missing query".to_owned());
    }
    parse_or(lex, "")
}

fn single_or(mut filters: Vec<Filter>, f: fn(Vec<Filter>) -> Filter) -> Filter {
    if filters.len() == 1 { filters.remove(0) } else { f(filters) }
}

fn parse_or(lex: &mut Lexer, field: &str) -> Result<Filter> {
    let mut filters = Vec::new();
    loop {
        filters.push(parse_and(lex, field)?);
        if lex.is_query_part_trailer() {
            return Ok(single_or(filters, Filter::Or));
        }
        lex.skip(&["or"]);
    }
}

fn parse_and(lex: &mut Lexer, field: &str) -> Result<Filter> {
    let mut filters = Vec::new();
    loop {
        filters.push(parse_generic(lex, field)?);
        if lex.is_keyword(&["or"]) || lex.is_query_part_trailer() {
            return Ok(single_or(filters, Filter::And));
        }
        lex.skip(&["and"]);
    }
}

fn parse_generic(lex: &mut Lexer, field: &str) -> Result<Filter> {
    lex.nested(|lex| parse_generic_inner(lex, field))
}

fn parse_generic_inner(lex: &mut Lexer, field: &str) -> Result<Filter> {
    if lex.is_keyword(&[""]) {
        return Err(format!("unexpected end of query after {}; expecting a filter", quote(lex.prev_raw_token)));
    }
    if lex.is_keyword(&["("]) {
        lex.check_prev_adjacent_token(&["|", ":", "(", "!", "-", "not", "and", "or"])?;
    } else {
        lex.check_prev_adjacent_token(&["|", ":", "(", "!", "-"])?;
    }
    if lex.is_quoted_token() {
        return parse_phrase(lex, field);
    }
    match crate::lexer::to_lower(&lex.token).as_str() {
        "{" => parse_stream(lex, field),
        "*" => parse_star(lex, field),
        "(" => parse_parens(lex, field),
        ">" => parse_compare(lex, field, ">"),
        "<" => parse_compare(lex, field, "<"),
        "=" => parse_eq(lex, field),
        "!=" => Ok(Filter::Not(Box::new(parse_eq(lex, field)?))),
        "~" => parse_tilda(lex, field),
        "!~" => Ok(Filter::Not(Box::new(parse_tilda(lex, field)?))),
        "not" | "!" | "-" => parse_not(lex, field),
        "contains_all" => parse_in_values(lex, field, "contains_all"),
        "contains_any" => parse_in_values(lex, field, "contains_any"),
        "in" => parse_in_values(lex, field, "in"),
        "contains_common_case" => parse_common_case(lex, field, "contains_common_case"),
        "equals_common_case" => parse_common_case(lex, field, "equals_common_case"),
        "exact" => parse_func_arg_with_prefix(lex, field, |phrase, is_prefix| {
            format!("={}{}", q::token(phrase), if is_prefix { "*" } else { "" })
        }),
        "i" => parse_func_arg_with_prefix(lex, field, |phrase, is_prefix| match (phrase, is_prefix) {
            ("", true) => "i(*)".to_owned(),
            _ => format!("i({}{})", q::token(phrase), if is_prefix { "*" } else { "" }),
        }),
        "ipv4_range" => parse_func(lex, field, parse_ipv4_range),
        "ipv6_range" => parse_func(lex, field, parse_ipv6_range),
        "len_range" => parse_func(lex, field, parse_len_range),
        "string_range" => parse_func(lex, field, |func, args| {
            let [a, b] = two_args(func, args)?;
            Ok(format!("{func}({}, {})", q::token(a), q::token(b)))
        }),
        "json_array_contains_any" => {
            parse_func(lex, field, |_, args| Ok(format!("json_array_contains_any({})", quoted_args(args))))
        }
        "seq" => parse_func(lex, field, |_, args| Ok(format!("seq({})", quoted_args(args)))),
        "eq_field" => parse_field_func(lex, field, "eq_field"),
        "le_field" => parse_field_func(lex, field, "le_field"),
        "lt_field" => parse_field_func(lex, field, "lt_field"),
        "pattern_match" | "pattern_match_full" | "pattern_match_prefix" | "pattern_match_suffix" => {
            parse_func(lex, field, |func, args| Ok(format!("{func}({})", q::token(one_arg(func, args)?))))
        }
        "value_type" => {
            parse_func(lex, field, |func, args| Ok(format!("value_type({})", q::token(one_arg(func, args)?))))
        }
        "range" => parse_range(lex, field),
        "re" => parse_func_args(lex, field, |func, args| regexp_filter(field, one_arg(func, args)?)),
        "_time" => parse_special_field(lex, field, parse_time_filter),
        "_stream_id" => parse_special_field(lex, field, parse_stream_id),
        "_stream" => parse_special_field(lex, field, |lex| parse_stream(lex, "_stream")),
        _ => parse_phrase(lex, field),
    }
}

/// A filter such as `_time:...`, unless the name is used as a phrase.
fn parse_special_field(lex: &mut Lexer, field: &str, parse: impl Fn(&mut Lexer) -> Result<Filter>) -> Result<Filter> {
    if !field.is_empty() {
        return parse_phrase(lex, field);
    }
    let state = lex.clone();
    lex.next_token();
    if !lex.skip(&[":"]) {
        *lex = state;
        return parse_phrase(lex, "");
    }
    parse(lex)
}

fn parse_phrase(lex: &mut Lexer, field: &str) -> Result<Filter> {
    let phrase = lex.next_compound_token_ext(if field.is_empty() { &[":"] } else { &[] })?;
    if !lex.is_skipped_space && lex.skip(&["*"]) {
        if field.is_empty() && lex.skip(&[":"]) {
            return parse_generic(lex, &format!("{phrase}*"));
        }
        return Ok(Filter::prefix(field, phrase));
    }
    if field.is_empty() && lex.skip(&[":"]) {
        return match phrase.as_str() {
            "_time" => parse_time_filter(lex),
            "_stream_id" => parse_stream_id(lex),
            "_stream" => parse_stream(lex, "_stream"),
            _ => parse_generic(lex, &phrase),
        };
    }
    Ok(Filter::text(field, q::token(&phrase)))
}

fn parse_parens(lex: &mut Lexer, field: &str) -> Result<Filter> {
    lex.next_token();
    let f = parse_or(lex, field)?;
    if !lex.skip(&[")"]) {
        return Err(format!("missing ')'; got {}", quote(&lex.token)));
    }
    Ok(f)
}

fn parse_not(lex: &mut Lexer, field: &str) -> Result<Filter> {
    lex.next_token();
    Ok(match parse_generic(lex, field)? {
        Filter::Not(f) => *f,
        f => Filter::Not(Box::new(f)),
    })
}

fn parse_star(lex: &mut Lexer, field: &str) -> Result<Filter> {
    lex.next_token();
    if field.is_empty() && lex.skip(&[":"]) {
        return parse_generic(lex, "*");
    }
    if lex.is_skipped_space || lex.is_query_part_trailer() {
        return Ok(Filter::prefix(field, String::new()));
    }
    let phrase = lex.next_compound_token().map_err(|e| format!("cannot read *substr* filter: {e}"))?;
    if lex.is_skipped_space || !lex.is_keyword(&["*"]) {
        return Err(format!("missing ending '*' in the *{}* filter", quote(&phrase)));
    }
    lex.next_token();
    if !lex.is_skipped_space && !lex.is_query_part_trailer() {
        return Err(format!("missing whitespace between *{}* and {}", quote(&phrase), quote(&lex.token)));
    }
    Ok(Filter::text(field, format!("*{}*", q::token(&phrase))))
}

/// Rejects filters such as `foo = bar`, which must be written as `foo:=bar`.
fn check_colon(lex: &Lexer, field: &str, op: &str) -> Result<()> {
    if lex.is_skipped_space && field.is_empty() {
        return Err(format!(
            "missing ':' in front of {}; see https://docs.victoriametrics.com/victorialogs/logsql/#filters",
            quote(op)
        ));
    }
    Ok(())
}

fn canonical(field: &str) -> &str {
    if field.is_empty() { "_msg" } else { field }
}

fn parse_tilda(lex: &mut Lexer, field: &str) -> Result<Filter> {
    let op = lex.take_token();
    if lex.is_keyword(&["-"]) {
        return Err(format!("regexp, which start with {}, must be put in quotes", quote(&lex.token)));
    }
    check_colon(lex, field, &op)?;
    let arg = lex
        .next_compound_token()
        .map_err(|e| format!("cannot read regexp for field {}: {e}", quote(canonical(field))))?;
    regexp_filter(field, &arg)
}

fn regexp_filter(field: &str, arg: &str) -> Result<Filter> {
    match arg {
        "" | ".*" => return Ok(Filter::Noop),
        ".+" => return Ok(Filter::prefix(field, String::new())),
        _ => {}
    }
    Regex::new(arg).map_err(|e| format!("invalid regexp {}:{}: {e:#}", quote(canonical(field)), quote(arg)))?;
    Ok(Filter::text(field, format!("~{}", q::token(arg))))
}

fn parse_eq(lex: &mut Lexer, field: &str) -> Result<Filter> {
    let op = lex.take_token();
    check_colon(lex, field, &op)?;
    let phrase = lex.next_compound_token().map_err(|e| format!("cannot parse token after {}: {e}", quote(&op)))?;
    let star = if !lex.is_skipped_space && lex.skip(&["*"]) { "*" } else { "" };
    Ok(Filter::text(field, format!("={}{star}", q::token(&phrase))))
}

/// `field:>value` and the like.
fn parse_compare(lex: &mut Lexer, field: &str, op: &str) -> Result<Filter> {
    lex.next_token();
    let or_equal = !lex.is_skipped_space && lex.skip(&["="]);
    let op = if or_equal { format!("{op}=") } else { op.to_owned() };
    check_colon(lex, field, &op)?;
    let state = lex.clone();
    let err = match parse_number(lex) {
        Ok((_, s)) => return Ok(Filter::text(field, op + &s)),
        Err(e) => e,
    };
    *lex = state;
    match lex.next_compound_token() {
        Ok(s) => Ok(Filter::text(field, op + &q::string_token(&s))),
        Err(_) => Err(format!("cannot parse [{}] as number: {}", err.token, err.error)),
    }
}

pub(crate) struct NumberError {
    /// The token which isn't a number, if it could be read.
    token: String,
    error: String,
}

impl std::fmt::Display for NumberError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}

/// A number and its text.
pub(crate) fn parse_number(lex: &mut Lexer) -> std::result::Result<(f64, String), NumberError> {
    let s = lex
        .next_compound_token()
        .map_err(|e| NumberError { token: String::new(), error: format!("cannot read number: {e}") })?;
    let f = parse_math_number(&s);
    if !f.is_nan() || s.eq_ignore_ascii_case("nan") {
        return Ok((f, s));
    }
    Err(NumberError { error: format!("cannot parse {} as float64", quote(&s)), token: s })
}

fn parse_range(lex: &mut Lexer, field: &str) -> Result<Filter> {
    let state = lex.clone();
    let func = lex.take_token();
    if !lex.is_keyword(&["(", "["]) {
        *lex = state;
        return parse_phrase(lex, field);
    }
    let open = lex.take_token();
    let (_, min) = parse_number(lex).map_err(|e| format!("cannot parse minValue in {func}(): {e}"))?;
    if !lex.is_keyword(&[","]) {
        return Err(format!("unexpected token {} ater {} in {func}(); want ','", quote(&lex.token), quote(&min)));
    }
    lex.next_token();
    let (_, max) = parse_number(lex).map_err(|e| format!("cannot parse maxValue in {func}(): {e}"))?;
    if !lex.is_keyword(&[")", "]"]) {
        return Err(format!("unexpected closing token {} in {func}(); want ')' or ']'", quote(&lex.token)));
    }
    let close = lex.take_token();
    Ok(Filter::text(field, format!("range{open}{min}, {max}{close}")))
}

fn quoted_args(args: &[String]) -> String {
    args.iter().map(|a| q::token(a)).collect::<Vec<_>>().join(",")
}

fn one_arg<'a>(func: &str, args: &'a [String]) -> Result<&'a str> {
    match args {
        [arg] => Ok(arg),
        _ => Err(format!("unexpected number of args for {func}(); got {}; want 1", args.len())),
    }
}

fn two_args<'a>(func: &str, args: &'a [String]) -> Result<[&'a str; 2]> {
    match args {
        [a, b] => Ok([a, b]),
        _ => Err(format!("unexpected number of args for {func}(); got {}; want 2", args.len())),
    }
}

/// `func(args)`; without the parentheses the name is a phrase.
fn parse_func_args(lex: &mut Lexer, field: &str, f: impl Fn(&str, &[String]) -> Result<Filter>) -> Result<Filter> {
    let state = lex.clone();
    let func = lex.take_token();
    if !lex.is_keyword(&["("]) {
        *lex = state;
        return parse_phrase(lex, field);
    }
    let args = parse_args_in_parens(lex).map_err(|e| format!("cannot parse {func}(): {e}"))?;
    f(&func, &args)
}

fn parse_func(lex: &mut Lexer, field: &str, f: impl Fn(&str, &[String]) -> Result<String>) -> Result<Filter> {
    parse_func_args(lex, field, |func, args| Ok(Filter::text(field, f(func, args)?)))
}

/// A comparison with another field.
fn parse_field_func(lex: &mut Lexer, field: &str, name: &str) -> Result<Filter> {
    parse_func_args(lex, field, |func, args| {
        let other = canonical(one_arg(func, args)?);
        Ok(Filter::Text(format!("{}{name}({})", q::field_name_prefix(field), q::token(other))))
    })
}

fn parse_func_arg_with_prefix(lex: &mut Lexer, field: &str, f: impl Fn(&str, bool) -> String) -> Result<Filter> {
    let state = lex.clone();
    let func = lex.take_token();
    if !lex.skip(&["("]) {
        *lex = state;
        return parse_phrase(lex, field);
    }
    let mut arg = String::new();
    let mut is_prefix = lex.skip(&["*"]);
    if !is_prefix {
        arg = lex.next_compound_token().map_err(|e| format!("cannot read {func}() arg: {e}"))?;
        is_prefix = !lex.is_skipped_space && lex.skip(&["*"]);
    }
    if !lex.skip(&[")"]) {
        return Err(format!("missing ')' for {func}; got {}", quote(&lex.token)));
    }
    Ok(Filter::text(field, f(&arg, is_prefix)))
}

fn parse_len_range(func: &str, args: &[String]) -> Result<String> {
    let [min, max] = two_args(func, args)?;
    parse_uint(min).map_err(|e| format!("cannot parse minLen at {func}(): {e}"))?;
    parse_uint(max).map_err(|e| format!("cannot parse maxLen at {func}(): {e}"))?;
    Ok(format!("len_range({min}, {max})"))
}

fn parse_ipv4_range(func: &str, args: &[String]) -> Result<String> {
    let print = |min: u32, max: u32| {
        format!("ipv4_range({}, {})", std::net::Ipv4Addr::from(min), std::net::Ipv4Addr::from(max))
    };
    if let [arg] = args {
        let (min, max) = parse_ipv4_cidr(arg)
            .ok_or_else(|| format!("cannot parse IPv4 address or IPv4 CIDR {} at {func}()", quote(arg)))?;
        return Ok(print(min, max));
    }
    let [a, b] = two_args(func, args)?;
    let min = try_parse_ipv4(a).ok_or_else(|| format!("cannot parse lower bound ip {} in {func}()", quote(a)))?;
    let max = try_parse_ipv4(b).ok_or_else(|| format!("cannot parse upper bound ip {} in {func}()", quote(b)))?;
    Ok(print(min, max))
}

fn parse_ipv4_cidr(s: &str) -> Option<(u32, u32)> {
    let Some((ip, bits)) = s.split_once('/') else { return try_parse_ipv4(s).map(|ip| (ip, ip)) };
    let ip = try_parse_ipv4(ip)?;
    let bits = try_parse_uint64(bits).filter(|b| *b <= 32)? as u32;
    let mask = u32::MAX.checked_shr(bits).unwrap_or(0);
    Some((ip & !mask, ip | mask))
}

/// An IPv6 address, or an IPv4 one mapped to IPv6. Zones are accepted and dropped, as in Go.
fn parse_ipv6(s: &str) -> Option<u128> {
    if !(2..=45).contains(&s.len()) {
        return None;
    }
    let addr = match s.split_once('%') {
        Some((_, "")) => return None,
        Some((addr, _)) if addr.contains(':') => addr,
        _ => s,
    };
    match addr.parse().ok()? {
        std::net::IpAddr::V4(ip) => Some(ip.to_ipv6_mapped().into()),
        std::net::IpAddr::V6(ip) => Some(ip.into()),
    }
}

fn parse_ipv6_cidr(s: &str) -> Option<(u128, u128)> {
    let Some((ip, bits)) = s.split_once('/') else { return parse_ipv6(s).map(|ip| (ip, ip)) };
    let ip = parse_ipv6(ip)?;
    let bits = try_parse_uint64(bits).filter(|b| *b <= 128)? as u32;
    let mask = u128::MAX.checked_shr(bits).unwrap_or(0);
    Some((ip & !mask, ip | mask))
}

fn parse_ipv6_range(func: &str, args: &[String]) -> Result<String> {
    let print = |min: u128, max: u128| {
        format!("ipv6_range({}, {})", std::net::Ipv6Addr::from(min), std::net::Ipv6Addr::from(max))
    };
    if let [arg] = args {
        let (min, max) = parse_ipv6_cidr(arg)
            .ok_or_else(|| format!("cannot parse IPv6 address or IPv6 CIDR {} at {func}()", quote(arg)))?;
        return Ok(print(min, max));
    }
    let [a, b] = two_args(func, args)?;
    let min = parse_ipv6(a).ok_or_else(|| format!("cannot parse lower bound ip {} in {func}()", quote(a)))?;
    let max = parse_ipv6(b).ok_or_else(|| format!("cannot parse upper bound ip {} in {func}()", quote(b)))?;
    Ok(print(min, max))
}

fn parse_common_case(lex: &mut Lexer, field: &str, func: &str) -> Result<Filter> {
    const MAX_UPPER: usize = 10;
    lex.next_token();
    let phrases = parse_args_in_parens(lex).map_err(|e| format!("cannot parse '{func}(...)' args: {e}"))?;
    if let Some(p) = phrases.iter().find(|p| p.chars().filter(|c| c.is_uppercase()).count() > MAX_UPPER) {
        return Err(format!(
            "cannot parse '{func}(...)': too many common_case combinations for the {}; reduce the number of uppercase letters here",
            quote(p)
        ));
    }
    Ok(Filter::text(field, format!("{func}({})", quoted_args(&phrases))))
}

/// The arguments of `in(...)`: values or a query.
enum InArgs {
    Any,
    Values(Vec<String>),
    Query(Query),
}

fn parse_in_args(lex: &mut Lexer, check: impl Fn(&[String]) -> Result<()>) -> Result<InArgs> {
    let state = lex.clone();
    let func = lex.take_token();
    let mut first = || {
        if !lex.is_keyword(&["("]) {
            return Err(format!("the {} must be put in quotes", quote(&func)));
        }
        match parse_args_in_parens_with_wildcard(lex).map_err(|e| format!("cannot parse {func}(): {e}"))? {
            None => Ok(InArgs::Any),
            Some(args) => {
                check(&args)?;
                Ok(InArgs::Values(args))
            }
        }
    };
    let err = match first() {
        Ok(args) => return Ok(args),
        Err(e) => e,
    };
    let state_first = std::mem::replace(lex, state);
    lex.next_token();
    let parse_query = |lex: &mut Lexer| {
        let query = parse_query_in_parens(lex)?;
        if query.is_star() {
            return Ok(InArgs::Any);
        }
        check_field_name_of_results(&query.pipes)?;
        Ok(InArgs::Query(query))
    };
    parse_query(lex).map_err(|_: String| {
        // The error about the values is simpler to debug.
        *lex = state_first;
        err
    })
}

fn parse_in_values(lex: &mut Lexer, field: &str, func: &'static str) -> Result<Filter> {
    Ok(match parse_in_args(lex, |_| Ok(()))? {
        InArgs::Any => Filter::Noop,
        InArgs::Values(values) => Filter::text(field, format!("{func}({})", quoted_args(&values))),
        InArgs::Query(query) => Filter::field(field, FieldFilter::Query { func, query: Box::new(query) }),
    })
}

/// Checks a stream id, which is a hex string of 24 bytes, and returns it in lowercase.
fn check_stream_id(s: &str) -> Result<String> {
    if s.len() == 48 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(s.to_ascii_lowercase());
    }
    Err(format!("cannot unmarshal _stream_id from {}", quote(s)))
}

fn parse_stream_id(lex: &mut Lexer) -> Result<Filter> {
    if !lex.is_keyword(&["in"]) {
        let id = lex.next_compound_token().and_then(|s| check_stream_id(&s));
        return Ok(Filter::Text(format!("_stream_id:{}", id.map_err(|e| format!("cannot parse _stream_id: {e}"))?)));
    }
    let check = |ids: &[String]| ids.iter().try_for_each(|id| check_stream_id(id).map(drop));
    Ok(match parse_in_args(lex, check)? {
        InArgs::Any => Filter::Noop,
        InArgs::Query(query) => Filter::StreamIdQuery(Box::new(query)),
        InArgs::Values(ids) => match ids.as_slice() {
            [id] => Filter::Text(format!("_stream_id:{}", id.to_ascii_lowercase())),
            _ => Filter::Text(format!("_stream_id:in({})", ids.join(",").to_ascii_lowercase())),
        },
    })
}

fn parse_stream(lex: &mut Lexer, field: &str) -> Result<Filter> {
    if !field.is_empty() && field != "_stream" {
        return Err(format!(
            "stream filter cannot be applied to {} field; it can be applied only to _stream field",
            quote(field)
        ));
    }
    Ok(Filter::Stream(parse_stream_filter(lex)?))
}

pub(crate) fn parse_args_in_parens(lex: &mut Lexer) -> Result<Vec<String>> {
    Ok(parse_args(lex, false)?.unwrap_or_default())
}

/// `None` if one of the arguments is `*`.
pub(crate) fn parse_args_in_parens_with_wildcard(lex: &mut Lexer) -> Result<Option<Vec<String>>> {
    parse_args(lex, true)
}

fn parse_args(lex: &mut Lexer, allow_wildcard: bool) -> Result<Option<Vec<String>>> {
    if !lex.skip(&["("]) {
        return Err("missing '('".to_owned());
    }
    let mut args = Vec::new();
    let mut is_wildcard = false;
    while !lex.is_keyword(&[")"]) {
        for c in [",", "("] {
            if lex.is_keyword(&[c]) {
                return Err(format!("unexpected '{c}'"));
            }
        }
        let arg = if allow_wildcard && lex.skip(&["*"]) {
            is_wildcard = true;
            "*".to_owned()
        } else {
            lex.next_compound_token().map_err(|e| format!("cannot parse arg: {e}"))?
        };
        if !lex.is_keyword(&[")"]) && !lex.skip(&[","]) {
            return Err(format!("missing ',' after {}; got {} instead", quote(&arg), quote(&lex.token)));
        }
        args.push(arg);
    }
    lex.next_token();
    Ok((!is_wildcard).then_some(args))
}
