//! `Query` of `parser.go`.
use std::sync::Arc;

use esm_runtime::gofmt::quote;

use crate::Result;
use crate::filter::{Filter, SharedFilter};
use crate::lexer::Lexer;
use crate::numbers::{sub_no_overflow, try_parse_duration, try_parse_uint64};
use crate::optimize::optimize_query;
use crate::parse_filter::parse_filter;
use crate::pipe::{Pipe, parse_pipes};

/// Queries longer than this are parsed on a thread with a big stack, since the parser recurses.
const MAX_INLINE_QUERY_LEN: usize = 256;
const STACK_SIZE: usize = 256 << 20;

/// `options(...)` in front of a query. The subqueries inherit them.
#[derive(Clone, Debug, Default)]
pub(crate) struct QueryOptions {
    /// Whether the query itself has options.
    pub need_print: bool,
    pub concurrency: u64,
    pub parallel_readers: u64,
    pub ignore_global_time_filter: Option<bool>,
    pub allow_partial_response: Option<bool>,
    pub time_offset: i64,
    pub time_offset_str: String,
    pub global_filter: Option<SharedFilter>,
}

/// A parsed LogsQL query. [`Display`](std::fmt::Display) prints it in the canonical form.
#[derive(Clone, Debug)]
pub struct Query {
    pub(crate) options: Arc<QueryOptions>,
    pub(crate) filter: Filter,
    pub(crate) pipes: Vec<Pipe>,
}

impl Query {
    /// Calls `f` for the query and then for its subqueries.
    pub(crate) fn visit(&mut self, f: &mut dyn FnMut(&mut Query)) {
        f(self);
        if self.options.global_filter.is_some()
            && let Some(filter) = &mut Arc::make_mut(&mut self.options).global_filter
        {
            Arc::make_mut(filter).visit_queries(f);
        }
        self.filter.visit_queries(f);
        self.pipes.iter_mut().for_each(|p| p.visit_queries(f));
    }

    /// Whether the query limits the time range on both sides.
    pub fn has_global_time_filter(&self) -> bool {
        let (start, end) = match &self.options.global_filter {
            None => self.filter.time_range(),
            Some(global) => {
                let both = Filter::And(vec![Filter::clone(global), self.filter.clone()]);
                crate::optimize::optimize_filter(both).time_range()
            }
        };
        start != i64::MIN && end != i64::MAX
    }

    /// Whether it is `*` without pipes and options.
    pub(crate) fn is_star(&self) -> bool {
        self.pipes.is_empty()
            && !self.options.need_print
            && (matches!(self.filter, Filter::Noop) || self.filter.is_star())
    }
}

/// Parses the query `s` and checks that it returns stats, as `ParseStatsQuery` does.
///
/// Relative time filters refer to `timestamp`, which is in nanoseconds.
pub fn parse_stats_query(s: &str, timestamp: i64) -> Result<Query> {
    with_big_stack(s, || {
        let q = parse(s, timestamp)?;
        q.get_stats_labels()?;
        Ok(q)
    })
}

/// `ParseQueryAtTimestamp`.
pub fn parse_query_at_timestamp(s: &str, timestamp: i64) -> Result<Query> {
    with_big_stack(s, || parse(s, timestamp))
}

fn with_big_stack(s: &str, f: impl FnOnce() -> Result<Query> + Send) -> Result<Query> {
    if s.len() <= MAX_INLINE_QUERY_LEN {
        return f();
    }
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().name("logsql-parser".into()).stack_size(STACK_SIZE);
        let handle = thread.spawn_scoped(scope, f).map_err(|e| format!("cannot start a thread for parsing: {e}"))?;
        handle.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

fn parse(s: &str, timestamp: i64) -> Result<Query> {
    let mut lex = Lexer::new(s, timestamp);
    let mut q = parse_query(&mut lex)?;
    if !lex.is_end() {
        return Err(format!(
            "unexpected unparsed tail after [{q}]; context: [{}]; tail: [{}{}]",
            lex.context(),
            lex.raw_token,
            lex.s
        ));
    }
    q.visit(&mut optimize_query);
    Ok(q)
}

pub(crate) fn parse_query_in_parens(lex: &mut Lexer) -> Result<Query> {
    if !lex.skip(&["("]) {
        return Err("missing '('".to_owned());
    }
    let q = lex.nested(parse_query)?;
    if !lex.skip(&[")"]) {
        return Err(format!("missing ')' after '({q}'"));
    }
    Ok(q)
}

fn parse_query(lex: &mut Lexer) -> Result<Query> {
    let options = parse_options(lex).map_err(|e| {
        format!(
            "cannot parse query options: {e}; context: [{}]; see https://docs.victoriametrics.com/victorialogs/logsql/#query-options",
            lex.context()
        )
    })?;
    let options = Arc::new(options);
    lex.options.push(Arc::clone(&options));
    let q = parse_query_body(lex, options);
    lex.options.pop();
    q
}

fn parse_query_body(lex: &mut Lexer, options: Arc<QueryOptions>) -> Result<Query> {
    let mut filter = parse_filter(lex).map_err(|e| format!("{e}; context: [{}]", lex.context()))?;
    if options.time_offset != 0 {
        shift_time(&mut filter, options.time_offset);
    }
    let mut pipes = Vec::new();
    if lex.skip(&["|"]) {
        pipes = parse_pipes(lex).map_err(|e| format!("{e}; context: [{}]", lex.context()))?;
    }
    lex.skip(&[";"]);
    Ok(Query { options, filter, pipes })
}

fn shift_time(filter: &mut Filter, offset: i64) {
    match filter {
        Filter::And(filters) | Filter::Or(filters) => filters.iter_mut().for_each(|f| shift_time(f, offset)),
        Filter::Not(f) => shift_time(f, offset),
        Filter::Time(t) => {
            t.min = sub_no_overflow(t.min, offset);
            t.max = sub_no_overflow(t.max, offset);
        }
        _ => {}
    }
}

fn parse_options(lex: &mut Lexer) -> Result<QueryOptions> {
    let mut opts = lex.options.last().map(|o| QueryOptions::clone(o)).unwrap_or_default();
    opts.need_print = false;
    if !lex.skip(&["options"]) {
        return Ok(opts);
    }
    if !lex.skip(&["("]) {
        return Err("missing '(' after 'options' keyword; wrap 'options' into quotes if you are searching for this word in the log message".to_owned());
    }
    loop {
        if lex.skip(&[")"]) {
            return Ok(opts);
        }
        let name =
            lex.next_compound_token().map_err(|e| format!("cannot parse the option name inside 'options': {e}"))?;
        if !lex.is_keyword(&["="]) {
            return Err(format!("missing '=' after {} key; got {} instead", quote(&name), quote(&lex.token)));
        }
        lex.next_token();
        parse_option(lex, &name, &mut opts)?;
        opts.need_print = true;
        if !lex.is_keyword(&[",", ")"]) {
            return Err(format!("unexpected token inside the 'options(...)': {}; want ',' or ')'", quote(&lex.token)));
        }
        lex.skip(&[","]);
    }
}

fn option_value(lex: &mut Lexer, name: &str) -> Result<String> {
    lex.next_compound_token().map_err(|e| format!("cannot read '{name}' value inside 'options': {e}"))
}

fn parse_option(lex: &mut Lexer, name: &str, opts: &mut QueryOptions) -> Result<()> {
    match name {
        "concurrency" | "parallel_readers" => {
            let v = option_value(lex, name)?;
            let n = try_parse_uint64(&v)
                .ok_or_else(|| format!("cannot parse '{name}={}' option as unsigned integer", quote(&v)))?;
            *(if name == "concurrency" { &mut opts.concurrency } else { &mut opts.parallel_readers }) = n;
        }
        "ignore_global_time_filter" | "allow_partial_response" => {
            let v = option_value(lex, name)?;
            let b = match v.as_str() {
                "1" | "t" | "T" | "true" | "TRUE" | "True" => true,
                "0" | "f" | "F" | "false" | "FALSE" | "False" => false,
                _ => {
                    let q = quote(&v);
                    return Err(format!(
                        "cannot parse '{name}={q}' option as boolean: strconv.ParseBool: parsing {q}: invalid syntax"
                    ));
                }
            };
            let dst = if name == "allow_partial_response" {
                &mut opts.allow_partial_response
            } else {
                &mut opts.ignore_global_time_filter
            };
            *dst = Some(b);
        }
        "time_offset" => {
            let v = option_value(lex, name)?;
            opts.time_offset = try_parse_duration(&v)
                .ok_or_else(|| format!("cannot parse 'time_offset={}' option as duration", quote(&v)))?;
            opts.time_offset_str = v;
        }
        "global_filter" => {
            let q = parse_query_in_parens(lex).map_err(|e| {
                format!("cannot parse global_filter at 'options'; it must have the the following format: global_filter=(_time:5m); error: {e}")
            })?;
            if !q.pipes.is_empty() {
                return Err(format!(
                    "global_filter at 'options' cannot contain pipes; it must contain only filters; got global_filter=({q})"
                ));
            }
            opts.global_filter = Some(Arc::new(q.filter));
        }
        _ => return Err(format!("unexpected option inside 'options': {}", quote(name))),
    }
    Ok(())
}

/// The field with the values for `in(query)`.
pub(crate) fn check_field_name_of_results(pipes: &[Pipe]) -> Result<()> {
    match pipes.last() {
        None => Err("missing 'fields' or 'uniq' pipes at the end of query".to_owned()),
        Some(p @ Pipe::Fields(f)) => {
            if f.len() == 1 && !f[0].ends_with('*') {
                return Ok(());
            }
            Err(format!("'{p}' pipe must contain only a single field name"))
        }
        Some(p @ Pipe::Uniq(u)) => {
            if u.by_fields.len() == 1 {
                return Ok(());
            }
            Err(format!("'{p}' pipe must contain only a single non-star field name"))
        }
        Some(_) => Err("missing 'fields' or 'uniq' pipe at the end of query".to_owned()),
    }
}
