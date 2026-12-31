//! The pipes which sort, limit and deduplicate rows.
use std::fmt::{Display, Formatter};

use esm_runtime::gofmt::quote;

use crate::lexer::Lexer;
use crate::numbers::{parse_uint, try_parse_uint64};
use crate::parse_filter::parse_number;
use crate::pipe::Pipe;
use crate::pipe_fields::{parse_comma_separated_names, parse_name, parse_names_in_parens};
use crate::{Result, quote as q};

const DEFAULT_LIMIT: u64 = 10;

/// `sort`, `first` or `last`. Zero means that there is no offset or limit.
#[derive(Clone, Debug, Default)]
pub(crate) struct SortPipe {
    /// The printed fields, such as `foo desc`.
    by_fields: Vec<String>,
    is_desc: bool,
    partition_by: Vec<String>,
    pub offset: u64,
    pub limit: u64,
    /// The name of the field with the rank, if it is wanted.
    rank: String,
}

fn rank_text(name: &str) -> String {
    match name {
        "" => String::new(),
        "rank" => " rank".to_owned(),
        _ => format!(" rank as {}", q::token(name)),
    }
}

impl SortPipe {
    fn by_text(&self) -> String {
        if self.by_fields.is_empty() { String::new() } else { format!(" by ({})", self.by_fields.join(", ")) }
    }

    fn partition_text(&self) -> String {
        if self.partition_by.is_empty() {
            return String::new();
        }
        format!(" partition by ({})", q::field_names(&self.partition_by))
    }

    pub fn fmt_sort(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let desc = if self.is_desc { " desc" } else { "" };
        write!(f, "sort{}{desc}{}", self.by_text(), self.partition_text())?;
        for (name, n) in [("offset", self.offset), ("limit", self.limit)] {
            if n > 0 {
                write!(f, " {name} {n}")?;
            }
        }
        f.write_str(&rank_text(&self.rank))
    }

    pub fn fmt_first_last(&self, f: &mut Formatter<'_>, name: &str) -> std::fmt::Result {
        let limit = if self.limit == 1 { String::new() } else { format!(" {}", self.limit) };
        write!(f, "{name}{limit}{}{}{}", self.by_text(), self.partition_text(), rank_text(&self.rank))
    }
}

/// `parseBySortFields`: the printed fields.
pub(crate) fn parse_by_sort_fields(lex: &mut Lexer) -> Result<Vec<String>> {
    if !lex.is_keyword(&["("]) {
        return Err("missing `(`".to_owned());
    }
    let mut fields = Vec::new();
    loop {
        lex.next_token();
        if lex.skip(&[")"]) {
            return Ok(fields);
        }
        let name = parse_name(lex).map_err(|e| format!("cannot parse field name: {e}"))?;
        let mut s = q::token(&name);
        if lex.skip(&["desc"]) {
            s += " desc";
        } else {
            lex.skip(&["asc"]);
        }
        fields.push(s);
        if lex.skip(&[")"]) {
            return Ok(fields);
        }
        if !lex.is_keyword(&[","]) {
            return Err(format!("unexpected token: {}; expecting ',' or ')'", quote(&lex.token)));
        }
    }
}

/// An optional `by (...)`.
fn parse_by(lex: &mut Lexer) -> Result<Vec<String>> {
    if !lex.is_keyword(&["by", "("]) {
        return Ok(Vec::new());
    }
    lex.skip(&["by"]);
    parse_by_sort_fields(lex).map_err(|e| format!("cannot parse 'by' clause: {e}"))
}

/// The rest of `partition by (...)`.
fn parse_partition(lex: &mut Lexer) -> Result<Vec<String>> {
    lex.skip(&["by"]);
    parse_names_in_parens(lex).map_err(|e| format!("cannot parse 'partition by' args: {e}"))
}

/// The rest of `rank as name`.
fn parse_rank(lex: &mut Lexer) -> Result<String> {
    if lex.skip(&["as"]) && (lex.is_keyword(&["("]) || lex.is_query_part_trailer()) {
        return Err("missing rank name".to_owned());
    }
    if lex.is_keyword(&["limit"]) || lex.is_query_part_trailer() {
        return Ok("rank".to_owned());
    }
    parse_name(lex)
}

/// `name N`.
fn parse_named_number(lex: &mut Lexer, name: &str) -> Result<u64> {
    lex.next_token();
    let s = lex.next_compound_token().map_err(|e| format!("cannot parse '{name}': {e}"))?;
    try_parse_uint64(&s).ok_or_else(|| format!("cannot parse {} as number in the '{name}'", quote(&s)))
}

/// An optional `limit N`; 0 if there is none.
pub(crate) fn parse_limit(lex: &mut Lexer) -> Result<u64> {
    if lex.is_keyword(&["limit"]) { parse_named_number(lex, "limit") } else { Ok(0) }
}

pub(crate) fn parse_sort(lex: &mut Lexer) -> Result<SortPipe> {
    let mut ps = SortPipe { by_fields: parse_by(lex)?, ..SortPipe::default() };
    ps.is_desc = lex.skip(&["desc"]);
    if !ps.is_desc {
        lex.skip(&["asc"]);
    }
    loop {
        if let Some(name) = ["offset", "limit"].into_iter().find(|name| lex.is_keyword(&[name])) {
            let n = parse_named_number(lex, name)?;
            let dst = if name == "offset" { &mut ps.offset } else { &mut ps.limit };
            if *dst > 0 {
                return Err(format!("duplicate '{name}'; the previous one is {dst}; the new one is {n}"));
            }
            *dst = n;
        } else if lex.skip(&["rank"]) {
            ps.rank = parse_rank(lex).map_err(|e| format!("cannot read rank field name: {e}"))?;
        } else if lex.is_keyword(&["partition"]) {
            if !ps.partition_by.is_empty() {
                return Err("duplicate 'partition by'".to_owned());
            }
            lex.next_token();
            ps.partition_by = parse_partition(lex)?;
        } else if !ps.partition_by.is_empty() && ps.limit == 0 {
            return Err("missing 'limit' for 'partition by'".to_owned());
        } else {
            return Ok(ps);
        }
    }
}

pub(crate) fn parse_first_last(lex: &mut Lexer) -> Result<SortPipe> {
    let mut ps = SortPipe { limit: 1, ..SortPipe::default() };
    if !lex.is_keyword(&["by", "partition", "rank", "("]) && !lex.is_query_part_trailer() {
        let s = lex.next_compound_token().map_err(|e| format!("cannot parse number: {e}"))?;
        ps.limit = try_parse_uint64(&s).ok_or_else(|| format!("expecting number; got {}", quote(&s)))?;
        if ps.limit < 1 {
            return Err(format!("the number must be bigger than 0; got {}", ps.limit));
        }
    }
    ps.by_fields = parse_by(lex)?;
    if lex.skip(&["partition"]) {
        ps.partition_by = parse_partition(lex)?;
    }
    if lex.skip(&["rank"]) {
        ps.rank = parse_rank(lex).map_err(|e| format!("cannot read rank field name: {e}"))?;
    }
    Ok(ps)
}

pub(crate) fn parse_limit_pipe(lex: &mut Lexer) -> Result<Pipe> {
    if lex.is_query_part_trailer() {
        return Ok(Pipe::Limit(DEFAULT_LIMIT));
    }
    let s = lex.next_compound_token().map_err(|e| format!("cannot parse rows limit: {e}"))?;
    let n = parse_uint(&s).map_err(|e| format!("cannot parse rows limit from {}: {e}", quote(&s)))?;
    Ok(Pipe::Limit(n))
}

/// `op` is the name of the pipe as it is written.
pub(crate) fn parse_offset_pipe(lex: &mut Lexer, op: &str) -> Result<Pipe> {
    let s = lex.next_compound_token().map_err(|e| format!("cannot parse '{op}': {e}"))?;
    let n = parse_uint(&s).map_err(|e| format!("cannot parse '{op} {s}': {e}"))?;
    Ok(Pipe::Offset(n))
}

/// `getUniqueResultName`.
fn unique_result_name(mut name: String, by_fields: &[String]) -> String {
    while by_fields.contains(&name) {
        name.push('s');
    }
    name
}

/// The fields of `top` and `uniq`. `next` are the keywords which may follow them.
fn parse_by_names(lex: &mut Lexer, next: &[&str]) -> Result<Vec<String>> {
    let has_by = lex.skip(&["by"]);
    if lex.is_keyword(&["("]) {
        return parse_names_in_parens(lex).map_err(|e| format!("cannot parse 'by(...)': {e}"));
    }
    if !lex.is_keyword(next) && !lex.is_query_part_trailer() {
        return parse_comma_separated_names(lex).map_err(|e| format!("cannot parse 'by ...': {e}"));
    }
    if has_by { Err("missing fields after 'by'".to_owned()) } else { Ok(Vec::new()) }
}

pub(crate) fn parse_top(lex: &mut Lexer) -> Result<Pipe> {
    let mut head = "top".to_owned();
    if q::is_number_prefix(&lex.token) {
        let (n, s) = parse_number(lex).map_err(|e| format!("cannot parse N in 'top': {e}"))?;
        if n < 1.0 {
            return Err(format!("value N in 'top {s}' must be integer bigger than 0"));
        }
        if n as u64 != DEFAULT_LIMIT {
            head += &format!(" {s}");
        }
    }
    let by_fields = parse_by_names(lex, &["hits", "rank"])?;
    if by_fields.is_empty() {
        return Err("expecting at least a single field in 'by(...)'".to_owned());
    }
    let print = |hits: &str, rank: &str| {
        let hits = if hits == "hits" { String::new() } else { format!(" hits as {}", q::token(hits)) };
        format!("{head} by ({}){hits}{}", q::field_names(&by_fields), rank_text(rank))
    };
    let mut hits = "hits".to_owned();
    let mut rank = String::new();
    loop {
        if lex.skip(&["hits"]) {
            lex.skip(&["as"]);
            hits = lex.next_compound_token().map_err(|e| format!("cannot parse 'hits' name: {e}"))?;
        } else if lex.skip(&["rank"]) {
            let name = parse_rank(lex)
                .map_err(|e| format!("cannot parse rank field name in [{}]: {e}", print(&hits, &rank)))?;
            rank = unique_result_name(name, &by_fields);
        } else {
            hits = unique_result_name(hits, &by_fields);
            return Ok(Pipe::text(print(&hits, &rank)));
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct UniqPipe {
    pub by_fields: Vec<String>,
    filter: String,
    has_hits: bool,
    pub limit: u64,
}

impl Display for UniqPipe {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "uniq by ({})", q::field_names(&self.by_fields))?;
        if !self.filter.is_empty() {
            write!(f, " filter {}", q::token(&self.filter))?;
        }
        if self.has_hits {
            f.write_str(" with hits")?;
        }
        if self.limit > 0 {
            write!(f, " limit {}", self.limit)?;
        }
        Ok(())
    }
}

pub(crate) fn parse_uniq(lex: &mut Lexer) -> Result<Pipe> {
    let by_fields = parse_by_names(lex, &["filter", "with", "hits", "limit"])?;
    if by_fields.is_empty() {
        return Err("missing fields inside 'by(...)'".to_owned());
    }
    let mut filter = String::new();
    if lex.skip(&["filter"]) {
        filter = lex.next_compound_token().map_err(|e| format!("cannot parse filter inside 'uniq' pipe: {e}"))?;
        if by_fields.len() != 1 && !filter.is_empty() {
            return Err(format!(
                "the 'filter {}' inside 'uniq' pipe cannot be applied to multiple fields [{}]",
                q::token(&filter),
                by_fields.join(" ")
            ));
        }
    }
    if lex.skip(&["with"]) && !lex.is_keyword(&["hits"]) {
        return Err("missing 'hits' after 'with'".to_owned());
    }
    let has_hits = lex.skip(&["hits"]);
    let limit = parse_limit(lex)?;
    Ok(Pipe::Uniq(UniqPipe { by_fields, filter, has_hits, limit }))
}
