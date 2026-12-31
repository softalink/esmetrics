//! `stream_filter.go`: `{tag="value",...}`.
use esm_runtime::gofmt::quote;
use esm_util::regexutil::PromRegex;

use crate::lexer::Lexer;
use crate::parse_filter::parse_args_in_parens_with_wildcard;
use crate::{Result, quote as q};

#[derive(Clone, Debug)]
pub(crate) struct StreamFilter {
    /// The printed tag filters: a disjunction of conjunctions.
    or_filters: Vec<Vec<String>>,
}

impl std::fmt::Display for StreamFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let all: Vec<String> = self.or_filters.iter().map(|tags| tags.join(",")).collect();
        write!(f, "{{{}}}", all.join(" or "))
    }
}

/// Joins the filters into a single one, unless some of them has an `or`.
pub(crate) fn merge_stream_filters(filters: Vec<StreamFilter>) -> Vec<StreamFilter> {
    if filters.len() < 2 || filters.iter().any(|f| f.or_filters.len() != 1) {
        return filters;
    }
    vec![StreamFilter { or_filters: vec![filters.into_iter().flat_map(|f| f.or_filters).flatten().collect()] }]
}

/// `regexp.QuoteMeta`.
fn quote_meta(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub(crate) fn parse_stream_filter(lex: &mut Lexer) -> Result<StreamFilter> {
    if !lex.skip(&["{"]) {
        return Err(format!("unexpected token {} instead of '{{' in _stream filter", quote(&lex.token)));
    }
    let mut or_filters = Vec::new();
    loop {
        or_filters.push(parse_tag_filters(lex)?);
        if lex.skip(&["}"]) {
            return Ok(StreamFilter { or_filters });
        }
        if !lex.skip(&["or"]) {
            return Err(format!("unexpected token in _stream filter: {}; want '}}' or 'or'", quote(&lex.token)));
        }
        if lex.is_keyword(&["}"]) {
            return Err("unexpected '}' after 'or' in _stream filter".to_owned());
        }
    }
}

fn parse_tag_filters(lex: &mut Lexer) -> Result<Vec<String>> {
    let mut filters = Vec::new();
    while !lex.is_keyword(&["}"]) {
        let filter = parse_tag_filter(lex)?;
        let done = lex.is_keyword(&["or", "}"]);
        if !done && !lex.skip(&[","]) {
            return Err(format!(
                "unexpected token {} in _stream filter after {}; want 'or', 'and', '}}' or ','",
                quote(&lex.token),
                quote(&filter)
            ));
        }
        filters.push(filter);
        if done {
            break;
        }
    }
    Ok(filters)
}

fn parse_tag_filter(lex: &mut Lexer) -> Result<String> {
    let name = lex.next_compound_token().map_err(|e| format!("cannot parse stream tag name inside {{...}}: {e}"))?;
    if !lex.is_keyword(&["=", "!=", "=~", "!~", "in", "not_in"]) {
        return Err(format!(
            "unsupported operation {} inside {{...}} for {} field; supported operations: =, !=, =~, !~, in, not_in",
            quote(&lex.token),
            quote(&name)
        ));
    }
    let mut op = lex.take_token();
    let value = if op == "in" || op == "not_in" {
        let args = parse_args_in_parens_with_wildcard(lex)
            .map_err(|e| format!("cannot read {op}() args inside {{...}}: {e}"))?;
        op = if op == "in" { "=~" } else { "!~" }.to_owned();
        match args {
            None => ".*".to_owned(),
            Some(args) => args.iter().map(|a| quote_meta(a)).collect::<Vec<_>>().join("|"),
        }
    } else {
        lex.next_compound_token()
            .map_err(|e| format!("cannot parse value for tag {} inside {{...}}: {e}", quote(&name)))?
    };
    if op == "=~" || op == "!~" {
        PromRegex::new(&value)
            .map_err(|e| format!("invalid regexp {} for {} inside {{...}}: {e:#}", quote(&value), quote(&name)))?;
    }
    Ok(format!("{}{op}{}", q::token(&name), quote(&value)))
}
