//! `pipe.go`: the pipes of a query.
use std::fmt::{Display, Formatter};

use esm_runtime::gofmt::quote;

use crate::filter::Filter;
use crate::lexer::{Lexer, is_word, to_lower};
use crate::pipe_math::MathEntry;
use crate::pipe_sort::{SortPipe, UniqPipe};
use crate::pipe_stats::{RunningStatsPipe, StatsPipe, is_stats_func_name};
use crate::query::{Query, parse_query_in_parens};
use crate::{Result, pipe_fields, pipe_math, pipe_sort, pipe_stats, pipe_text, quote as q};

#[derive(Clone, Debug)]
pub(crate) enum Pipe {
    Filter(Filter),
    Fields(Vec<String>),
    Delete(Vec<String>),
    /// `copy src as dst, ...`; the fields may be prefixes.
    Copy(Vec<(String, String)>),
    Rename(Vec<(String, String)>),
    Math(Vec<MathEntry>),
    Stats(StatsPipe),
    RunningStats(RunningStatsPipe),
    Sort(SortPipe),
    First(SortPipe),
    Last(SortPipe),
    Uniq(UniqPipe),
    Limit(u64),
    Offset(u64),
    Format {
        text: ConditionalText,
        result_field: String,
    },
    UnpackJson {
        text: ConditionalText,
        fields: Vec<String>,
    },
    /// `union` or `join`.
    Subquery {
        prefix: String,
        source: Source,
        suffix: String,
    },
    /// Any other pipe, as it is printed.
    Text(ConditionalText),
}

/// The text of a pipe which may have a condition: `head if (condition)tail`.
#[derive(Clone, Debug)]
pub(crate) struct ConditionalText {
    pub head: &'static str,
    pub condition: Option<Filter>,
    pub tail: String,
}

#[derive(Clone, Debug)]
pub(crate) enum Source {
    /// The printed `rows(...)`.
    Rows(String),
    Query(Box<Query>),
}

/// The text ` if (condition)`.
pub(crate) fn condition_text(condition: &Option<Filter>) -> String {
    condition.as_ref().map_or_else(String::new, |f| format!(" if ({f})"))
}

impl Display for ConditionalText {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}{}", self.head, condition_text(&self.condition), self.tail)
    }
}

impl Display for Pipe {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let pairs = |pairs: &[(String, String)]| {
            let a: Vec<_> =
                pairs.iter().map(|(a, b)| format!("{} as {}", q::field_filter(a), q::field_filter(b))).collect();
            a.join(", ")
        };
        match self {
            Pipe::Filter(filter) => write!(f, "filter {filter}"),
            Pipe::Fields(fields) => write!(f, "fields {}", q::field_filters(fields)),
            Pipe::Delete(fields) => write!(f, "delete {}", q::field_filters(fields)),
            Pipe::Copy(p) => write!(f, "copy {}", pairs(p)),
            Pipe::Rename(p) => write!(f, "rename {}", pairs(p)),
            Pipe::Math(entries) => {
                let entries: Vec<_> = entries.iter().map(ToString::to_string).collect();
                write!(f, "math {}", entries.join(", "))
            }
            Pipe::Stats(p) => write!(f, "{p}"),
            Pipe::RunningStats(p) => write!(f, "{p}"),
            Pipe::Sort(p) => p.fmt_sort(f),
            Pipe::First(p) => p.fmt_first_last(f, "first"),
            Pipe::Last(p) => p.fmt_first_last(f, "last"),
            Pipe::Uniq(p) => write!(f, "{p}"),
            Pipe::Limit(n) => write!(f, "limit {n}"),
            Pipe::Offset(n) => write!(f, "offset {n}"),
            Pipe::Format { text, .. } | Pipe::UnpackJson { text, .. } | Pipe::Text(text) => write!(f, "{text}"),
            Pipe::Subquery { prefix, source: Source::Rows(rows), suffix } => write!(f, "{prefix}{rows}{suffix}"),
            Pipe::Subquery { prefix, source: Source::Query(query), suffix } => write!(f, "{prefix}({query}){suffix}"),
        }
    }
}

impl Pipe {
    pub fn text(s: impl Into<String>) -> Pipe {
        Pipe::Text(ConditionalText { head: "", condition: None, tail: s.into() })
    }

    /// Calls `f` for the queries inside the pipe.
    pub fn visit_queries(&mut self, f: &mut dyn FnMut(&mut Query)) {
        match self {
            Pipe::Filter(filter) => filter.visit_queries(f),
            Pipe::Stats(p) => p.conditions().for_each(|c| c.visit_queries(f)),
            Pipe::Format { text, .. } | Pipe::UnpackJson { text, .. } | Pipe::Text(text) => {
                if let Some(condition) = &mut text.condition {
                    condition.visit_queries(f);
                }
            }
            Pipe::Subquery { source: Source::Query(query), .. } => query.visit(f),
            _ => {}
        }
    }
}

const PIPE_NAMES: &[&str] = &[
    "block_stats",
    "blocks_count",
    "coalesce",
    "collapse_nums",
    "copy",
    "cp",
    "decolorize",
    "del",
    "delete",
    "drop",
    "drop_empty_fields",
    "extract",
    "extract_regexp",
    "eval",
    "facets",
    "field_names",
    "field_values",
    "fields",
    "filter",
    "first",
    "format",
    "generate_sequence",
    "hash",
    "join",
    "json_array_concat",
    "json_array_len",
    "head",
    "keep",
    "last",
    "len",
    "limit",
    "math",
    "mv",
    "offset",
    "order",
    "pack_json",
    "pack_logfmt",
    "query_stats",
    "rename",
    "replace",
    "replace_regexp",
    "rm",
    "running_stats",
    "sample",
    "set_stream_fields",
    "skip",
    "sort",
    "split",
    "stats",
    "stats_remote",
    "stream_context",
    "time_add",
    "top",
    "total_stats",
    "union",
    "uniq",
    "unpack_json",
    "unpack_logfmt",
    "unpack_syslog",
    "unpack_words",
    "unroll",
    "where",
];

/// Whether the lowercase `s` is the name of a pipe.
pub(crate) fn is_pipe_name(s: &str) -> bool {
    PIPE_NAMES.contains(&s)
}

pub(crate) fn parse_pipes(lex: &mut Lexer) -> Result<Vec<Pipe>> {
    let mut pipes = Vec::new();
    loop {
        let p = parse_pipe(lex)?;
        if !lex.is_query_part_trailer() {
            return Err(format!("unexpected token after [{p}]: {}; expecting '|', ';' or ')'", quote(&lex.token)));
        }
        pipes.push(p);
        if !lex.skip(&["|"]) {
            return Ok(pipes);
        }
    }
}

fn parse_pipe(lex: &mut Lexer) -> Result<Pipe> {
    let name = to_lower(&lex.token);
    if !lex.is_quoted_token() && is_pipe_name(&name) {
        return parse_named_pipe(lex, &name).map_err(|e| format!("cannot parse {} pipe: {e}", quote(&name)));
    }
    if is_stats_func_name(&to_lower(lex.raw_token)) || lex.is_keyword(&["by", "("]) {
        return pipe_stats::parse_stats(lex, false).map_err(|e| format!("cannot parse 'stats' pipe: {e}"));
    }
    if is_likely_filter_pipe(lex) {
        return pipe_text::parse_filter_pipe(lex).map_err(|e| format!("cannot parse 'filter' pipe: {e}"));
    }
    let token = quote(&lex.token);
    Err(format!(
        "unexpected pipe name {token}; probably, 'filter' is missing in front of {token}; \
         see https://docs.victoriametrics.com/victorialogs/logsql/#filter-pipe"
    ))
}

fn is_likely_filter_pipe(lex: &Lexer) -> bool {
    if lex.is_quoted_token() || !is_word(&lex.token) || lex.is_keyword(&["not"]) {
        return true;
    }
    let mut lex = lex.clone();
    lex.next_compound_token_ext(&[":"]).is_ok() && lex.is_keyword(&[":"])
}

fn parse_named_pipe(lex: &mut Lexer, name: &str) -> Result<Pipe> {
    if matches!(name, "stats" | "stats_remote") {
        return pipe_stats::parse_stats(lex, true);
    }
    // The name of the pipe as it is written.
    let op = lex.take_token();
    match name {
        "block_stats" | "drop_empty_fields" | "query_stats" => Ok(Pipe::text(name)),
        "blocks_count" => pipe_text::parse_blocks_count(lex),
        "coalesce" => pipe_fields::parse_coalesce(lex),
        "collapse_nums" => pipe_text::parse_collapse_nums(lex),
        "copy" | "cp" => pipe_fields::parse_pairs(lex, "',', '|', ';' or ')'").map(Pipe::Copy),
        "rename" | "mv" => pipe_fields::parse_pairs(lex, "',', '|' or ')'").map(Pipe::Rename),
        "decolorize" => pipe_text::parse_decolorize(lex),
        "delete" | "del" | "rm" | "drop" => pipe_fields::parse_comma_separated_filters(lex).map(Pipe::Delete),
        "extract" => pipe_text::parse_extract(lex),
        "extract_regexp" => pipe_text::parse_extract_regexp(lex),
        "math" | "eval" => pipe_math::parse_math(lex),
        "facets" => pipe_text::parse_facets(lex),
        "field_names" => pipe_text::parse_field_names(lex),
        "field_values" => pipe_text::parse_field_values(lex),
        "fields" | "keep" => pipe_fields::parse_comma_separated_filters(lex).map(Pipe::Fields),
        "filter" | "where" => pipe_text::parse_filter_pipe(lex),
        "first" => pipe_sort::parse_first_last(lex).map(Pipe::First),
        "last" => pipe_sort::parse_first_last(lex).map(Pipe::Last),
        "format" => pipe_text::parse_format(lex),
        "generate_sequence" => pipe_text::parse_generate_sequence(lex),
        "hash" => pipe_fields::parse_field_func(lex, "hash", "hash"),
        "json_array_len" => pipe_fields::parse_field_func(lex, "json_array_len", "len"),
        "len" => pipe_fields::parse_field_func(lex, "len", "len"),
        "join" => parse_join(lex),
        "union" => Ok(Pipe::Subquery {
            prefix: "union ".to_owned(),
            source: parse_source(lex, "union")?,
            suffix: String::new(),
        }),
        "json_array_concat" => pipe_text::parse_json_array_concat(lex),
        "limit" | "head" => pipe_sort::parse_limit_pipe(lex),
        "offset" | "skip" => pipe_sort::parse_offset_pipe(lex, &op),
        "sort" | "order" => pipe_sort::parse_sort(lex).map(Pipe::Sort),
        "pack_json" => pipe_fields::parse_pack(lex, "pack_json"),
        "pack_logfmt" => pipe_fields::parse_pack(lex, "pack_logfmt"),
        "replace" => pipe_text::parse_replace(lex, false),
        "replace_regexp" => pipe_text::parse_replace(lex, true),
        "running_stats" => pipe_stats::parse_running_stats(lex, false),
        "total_stats" => pipe_stats::parse_running_stats(lex, true),
        "sample" => pipe_text::parse_sample(lex),
        "set_stream_fields" => pipe_fields::parse_set_stream_fields(lex),
        "split" => pipe_text::parse_split(lex),
        "stream_context" => pipe_text::parse_stream_context(lex),
        "time_add" => pipe_text::parse_time_add(lex),
        "top" => pipe_sort::parse_top(lex),
        "uniq" => pipe_sort::parse_uniq(lex),
        "unpack_json" => pipe_fields::parse_unpack_json(lex),
        "unpack_logfmt" => pipe_fields::parse_unpack_logfmt(lex),
        "unpack_syslog" => pipe_fields::parse_unpack_syslog(lex),
        "unpack_words" => pipe_fields::parse_unpack_words(lex),
        "unroll" => pipe_fields::parse_unroll(lex),
        _ => Err(format!("BUG: there is no parser of the pipe {}", quote(name))),
    }
}

fn parse_join(lex: &mut Lexer) -> Result<Pipe> {
    lex.skip(&["by", "on"]);
    let by_fields =
        pipe_fields::parse_names_in_parens(lex).map_err(|e| format!("cannot parse 'by(...)' at 'join': {e}"))?;
    if by_fields.is_empty() {
        return Err("'by(...)' at 'join' must contain at least a single field".to_owned());
    }
    let source = parse_source(lex, "join")?;
    let prefix = format!("join by ({}) ", q::field_names(&by_fields));
    let mut is_inner = lex.skip(&["inner"]);
    let mut result_prefix = String::new();
    if lex.skip(&["prefix"]) {
        result_prefix = lex.next_compound_token().map_err(|e| {
            let suffix = if is_inner { " inner" } else { "" }.to_owned();
            let p = Pipe::Subquery { prefix: prefix.clone(), source: source.clone(), suffix };
            format!("cannot read prefix for [{p}]: {e}")
        })?;
        is_inner = is_inner || lex.skip(&["inner"]);
    }
    let mut suffix = if is_inner { " inner" } else { "" }.to_owned();
    if !result_prefix.is_empty() {
        suffix += &format!(" prefix {}", q::token(&result_prefix));
    }
    Ok(Pipe::Subquery { prefix, source, suffix })
}

fn parse_source(lex: &mut Lexer, pipe: &str) -> Result<Source> {
    if lex.is_keyword(&["rows"]) {
        return parse_rows(lex).map(Source::Rows).map_err(|e| format!("cannot parse rows inside '{pipe}': {e}"));
    }
    let query = parse_query_in_parens(lex).map_err(|e| format!("cannot parse subquery inside '{pipe}': {e}"))?;
    Ok(Source::Query(Box::new(query)))
}

fn parse_rows(lex: &mut Lexer) -> Result<String> {
    lex.next_token();
    if !lex.skip(&["("]) {
        return Err("missing '(' after 'rows' prefix".to_owned());
    }
    let mut rows = Vec::new();
    while !lex.is_keyword(&[")"]) {
        rows.push(row_json(&parse_row(lex)?));
        lex.skip(&[","]);
    }
    lex.next_token();
    Ok(format!("rows({})", rows.join(",")))
}

fn parse_row(lex: &mut Lexer) -> Result<Vec<(String, String)>> {
    if !lex.skip(&["{"]) {
        return Err(format!("missing '{{'; got {} instead", quote(&lex.token)));
    }
    let mut fields = Vec::new();
    while !lex.is_keyword(&["}"]) {
        let name = lex.take_token();
        if !lex.skip(&[":", "="]) {
            return Err(format!("missing ':' or '=' after {}; got [{}] instead", quote(&name), lex.token));
        }
        let value = lex.next_compound_token().map_err(|e| format!("cannot read value after {}: {e}", quote(&name)))?;
        fields.push((name, value));
        lex.skip(&[","]);
    }
    lex.next_token();
    Ok(fields)
}

/// `MarshalFieldsToJSON`, which skips the fields without values.
fn row_json(fields: &[(String, String)]) -> String {
    use esm_util::stringsutil::json_string;
    let fields: Vec<_> = fields
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| {
            let name = if name.is_empty() { "_msg" } else { name };
            format!("{}:{}", json_string(name), json_string(value))
        })
        .collect();
    format!("{{{}}}", fields.join(","))
}
