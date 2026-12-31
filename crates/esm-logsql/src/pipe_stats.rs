//! `pipe_stats.go` and `pipe_running_stats.go`.
use std::collections::HashMap;
use std::fmt::{Display, Formatter};

use esm_runtime::gofmt::quote;

use crate::filter::Filter;
use crate::lexer::{Lexer, to_lower};
use crate::numbers::{
    NSECS_PER_DAY, NSECS_PER_HOUR, NSECS_PER_MICROSECOND, NSECS_PER_MILLISECOND, NSECS_PER_MINUTE, NSECS_PER_SECOND,
    NSECS_PER_WEEK, try_parse_bytes, try_parse_duration, try_parse_float64, try_parse_ipv4_mask,
};
use crate::pipe::{Pipe, condition_text};
use crate::pipe_fields::{parse_condition, parse_filters_in_parens, parse_name, parse_names_in_parens};
use crate::pipe_sort::{parse_by_sort_fields, parse_limit};
use crate::prefixfilter::{is_wildcard_filter, match_all};
use crate::{Result, quote as q};

const STATS_FUNCS: &[&str] = &[
    "any",
    "avg",
    "count",
    "count_empty",
    "count_uniq",
    "count_uniq_hash",
    "field_max",
    "field_min",
    "histogram",
    "json_values",
    "max",
    "median",
    "min",
    "quantile",
    "rate",
    "rate_sum",
    "row_any",
    "row_max",
    "row_min",
    "stddev",
    "sum",
    "sum_len",
    "uniq_values",
    "values",
];
const RUNNING_STATS_FUNCS: &[&str] = &["count", "first", "last", "max", "min", "sum"];

/// Whether the lowercase `s` is a function of the `stats` pipe.
pub(crate) fn is_stats_func_name(s: &str) -> bool {
    STATS_FUNCS.contains(&s)
}

/// `name:bucket offset off`; only the name matters, the rest is kept as text.
#[derive(Clone, Debug)]
pub(crate) struct ByField {
    pub name: String,
    bucket: String,
}

impl Display for ByField {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", q::token(&self.name), self.bucket)
    }
}

#[derive(Clone, Debug)]
struct Func {
    text: String,
    /// Whether the function returns whole rows, which aren't metrics.
    is_row: bool,
}

/// A result of a function, computed over the rows which match the condition.
#[derive(Clone, Debug)]
struct StatsResult {
    condition: Option<Filter>,
    name: String,
}

#[derive(Clone, Debug)]
struct Entry {
    func: Func,
    /// Whether the results are the cases of a `switch(...)`.
    is_switch: bool,
    results: Vec<StatsResult>,
}

impl StatsResult {
    fn case_text(&self) -> String {
        match &self.condition {
            None => format!("default as {}", q::token(&self.name)),
            Some(c) => format!("case ({c}) as {}", q::token(&self.name)),
        }
    }
}

impl Display for Entry {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.func.text)?;
        if self.is_switch {
            let cases: Vec<_> = self.results.iter().map(StatsResult::case_text).collect();
            return write!(f, " switch({})", cases.join(", "));
        }
        self.results.iter().try_for_each(|r| write!(f, "{} as {}", condition_text(&r.condition), q::token(&r.name)))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StatsPipe {
    is_remote: bool,
    pub by_fields: Vec<ByField>,
    entries: Vec<Entry>,
}

impl StatsPipe {
    pub fn conditions(&mut self) -> impl Iterator<Item = &mut Filter> {
        self.entries.iter_mut().flat_map(|e| &mut e.results).filter_map(|r| r.condition.as_mut())
    }

    /// The names of the results, and whether they are rows.
    pub fn results(&self) -> impl Iterator<Item = (&str, bool)> {
        self.entries.iter().flat_map(|e| e.results.iter().map(|r| (r.name.as_str(), e.func.is_row)))
    }
}

impl Display for StatsPipe {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.is_remote { "stats_remote" } else { "stats" })?;
        if !self.by_fields.is_empty() {
            let fields: Vec<_> = self.by_fields.iter().map(ToString::to_string).collect();
            write!(f, " by ({})", fields.join(", "))?;
        }
        for (i, e) in self.entries.iter().enumerate() {
            write!(f, "{}{e}", if i > 0 { ", " } else { " " })?;
        }
        Ok(())
    }
}

pub(crate) fn parse_stats(lex: &mut Lexer, has_keyword: bool) -> Result<Pipe> {
    let is_remote = has_keyword && lex.is_keyword(&["stats_remote"]);
    if has_keyword {
        lex.next_token();
    }
    let mut by_fields = Vec::new();
    if lex.is_keyword(&["by", "("]) {
        lex.skip(&["by"]);
        by_fields = parse_by_fields(lex).map_err(|e| format!("cannot parse 'by' clause: {e}"))?;
    }
    let mut entries = Vec::new();
    loop {
        let entry = parse_entry(lex)?;
        let done = lex.is_query_part_trailer();
        if !done && !lex.skip(&[","]) {
            return Err(format!("unexpected token {} after [{entry}]; want ',', '|', ';' or ')'", quote(&lex.token)));
        }
        entries.push(entry);
        if done {
            break;
        }
    }
    let ps = StatsPipe { is_remote, by_fields, entries };
    check_result_names(&ps)?;
    Ok(Pipe::Stats(ps))
}

fn check_result_names(ps: &StatsPipe) -> Result<()> {
    let by_fields: HashMap<&str, &ByField> = ps.by_fields.iter().map(|bf| (bf.name.as_str(), bf)).collect();
    let mut seen: HashMap<&str, &str> = HashMap::new();
    for (func, result) in ps.entries.iter().flat_map(|e| e.results.iter().map(|r| (e.func.text.as_str(), r))) {
        let name = result.name.as_str();
        if let Some(bf) = by_fields.get(name) {
            return Err(format!(
                "the {} is used as 'by' field [{bf}], so it cannot be used as result name for [{func}]",
                quote(name)
            ));
        }
        if let Some(prev) = seen.insert(name, func) {
            return Err(format!("cannot use identical result name {} for [{prev}] and [{func}]", quote(name)));
        }
    }
    Ok(())
}

fn parse_entry(lex: &mut Lexer) -> Result<Entry> {
    let func = parse_func(lex, STATS_FUNCS, parse_stats_func)?;
    if lex.skip(&["switch"]) {
        let results = parse_switch(lex).map_err(|e| format!("cannot parse 'switch' for [{}]: {e}", func.text))?;
        return Ok(Entry { func, is_switch: true, results });
    }
    let condition =
        parse_condition(lex, &["if"]).map_err(|e| format!("cannot parse 'if' filter for [{}]: {e}", func.text))?;
    let name = if lex.is_keyword(&[","]) || lex.is_query_part_trailer() {
        format!("{}{}", func.text, condition_text(&condition))
    } else {
        parse_result_name(lex, &func)?
    };
    Ok(Entry { func, is_switch: false, results: vec![StatsResult { condition, name }] })
}

fn parse_result_name(lex: &mut Lexer, func: &Func) -> Result<String> {
    lex.skip(&["as"]);
    parse_name(lex).map_err(|e| format!("cannot parse result name for [{}]: {e}", func.text))
}

fn parse_switch(lex: &mut Lexer) -> Result<Vec<StatsResult>> {
    if !lex.skip(&["("]) {
        return Err("missing '(' after the 'switch'".to_owned());
    }
    let mut cases: Vec<StatsResult> = Vec::new();
    while !lex.is_keyword(&[")"]) {
        let condition = parse_condition(lex, &["case", "if"]).map_err(|e| format!("cannot parse case filter: {e}"))?;
        if condition.is_none() {
            if !lex.is_keyword(&["default"]) {
                return Err(format!(
                    "unexpected token inside switch(...): {}; want 'case' or 'default'",
                    quote(&lex.token)
                ));
            }
            if cases.iter().any(|c| c.condition.is_none()) {
                return Err("switch(...) cannot contain more than one 'default'".to_owned());
            }
            lex.next_token();
        }
        lex.skip(&["as"]);
        let name = parse_name(lex).map_err(|e| match &condition {
            Some(c) => format!("cannot parse result name for the case ({c}): {e}"),
            None => format!("cannot parse result name for the default case: {e}"),
        })?;
        let case = StatsResult { condition, name };
        if !lex.is_keyword(&[",", ")"]) {
            return Err(format!("unexpected token after {}: {}; want ',' or ')'", case.case_text(), quote(&lex.token)));
        }
        lex.skip(&[","]);
        cases.push(case);
    }
    if cases.is_empty() {
        return Err("switch(...) must contain at least a single 'case' or 'default'".to_owned());
    }
    lex.next_token();
    Ok(cases)
}

/// Parses one of the functions `names` with `parse`, which starts after the name.
fn parse_func(lex: &mut Lexer, names: &[&str], parse: fn(&mut Lexer, &str) -> Result<Func>) -> Result<Func> {
    let name = to_lower(&lex.token);
    if lex.is_quoted_token() || !names.contains(&name.as_str()) {
        return Err(format!("unknown stats func {}", quote(&lex.token)));
    }
    lex.next_token();
    parse(lex, &name).map_err(|e| format!("cannot parse {} func: {e}", quote(&name)))
}

/// `parseStatsFuncFieldFilters`.
fn parse_field_filters(lex: &mut Lexer, func: &str) -> Result<Vec<String>> {
    let fields = parse_filters_in_parens(lex).map_err(|e| format!("cannot parse {} args: {e}", quote(func)))?;
    Ok(if fields.is_empty() { vec!["*".to_owned()] } else { fields })
}

/// `parseStatsFuncFields`.
fn parse_fields(lex: &mut Lexer, func: &str) -> Result<Vec<String>> {
    let fields = parse_filters_in_parens(lex).map_err(|e| format!("cannot parse {} args: {e}", quote(func)))?;
    match fields.iter().find(|f| is_wildcard_filter(f)) {
        Some(f) => Err(format!("unexpected wildcard filter {} inside {func}()", quote(f))),
        None => Ok(fields),
    }
}

/// `parseStatsFuncArgs`.
fn parse_args(lex: &mut Lexer, func: &str) -> Result<Vec<String>> {
    parse_names_in_parens(lex).map_err(|e| format!("cannot parse {} args: {e}", quote(func)))
}

/// `%q` of a list.
fn quoted_list(list: &[String]) -> String {
    format!("[{}]", list.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" "))
}

/// An optional ` limit N`.
fn parse_limit_text(lex: &mut Lexer) -> Result<String> {
    let n = parse_limit(lex)?;
    Ok(if n > 0 { format!(" limit {n}") } else { String::new() })
}

/// The rest of the fields after the first argument, printed unless they are all the fields.
fn rest_text(fields: &[String]) -> String {
    if fields.is_empty() || match_all(fields) { String::new() } else { format!(", {}", q::field_filters(fields)) }
}

fn parse_stats_func(lex: &mut Lexer, func: &str) -> Result<Func> {
    let is_row = matches!(func, "row_any" | "row_min" | "row_max");
    let text = match func {
        "any" => {
            let args = parse_args(lex, func)?;
            let [name] = args.as_slice() else {
                return Err(format!(
                    "unexpected number of args for 'any' function; got {}; want 1; args: {}",
                    args.len(),
                    quoted_list(&args)
                ));
            };
            format!("any({})", q::token(name))
        }
        "count_uniq" | "count_uniq_hash" => {
            let fields = parse_fields(lex, func)?;
            if fields.is_empty() {
                return Err("expecting at least a single field".to_owned());
            }
            format!("{func}({}){}", q::field_names(&fields), parse_limit_text(lex)?)
        }
        "field_max" | "field_min" => {
            let args = parse_args(lex, func)?;
            if args.len() != 2 {
                return Err(format!(
                    "unexpected number of arguments for '{func}' func; got {} args; want 2; args={}",
                    args.len(),
                    quoted_list(&args)
                ));
            }
            format!("{func}({})", q::field_names(&args))
        }
        "histogram" => {
            let fields = parse_fields(lex, func).map_err(|e| format!("cannot parse field name: {e}"))?;
            let [name] = fields.as_slice() else {
                return Err(format!("'histogram' accepts only a single field; got {} fields", fields.len()));
            };
            format!("histogram({})", q::token(name))
        }
        "json_values" => {
            let mut s = format!("json_values({})", q::field_filters(&parse_field_filters(lex, func)?));
            if lex.skip(&["sort", "order"]) {
                lex.skip(&["by"]);
                let by = parse_by_sort_fields(lex).map_err(|e| format!("cannot parse 'sort': {e}"))?;
                if !by.is_empty() {
                    s += &format!(" sort by ({})", by.join(", "));
                }
            }
            s + &parse_limit_text(lex)?
        }
        "quantile" => {
            let args = parse_field_filters(lex, func)?;
            let phi = &args[0];
            let Some(v) = try_parse_float64(phi) else {
                return Err(format!("phi arg in 'quantile' must be floating point number; got {}", quote(phi)));
            };
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("phi arg in 'quantile' must be in the range [0..1]; got {}", quote(phi)));
            }
            format!("quantile({phi}{})", rest_text(&args[1..]))
        }
        "rate" => {
            let fields = parse_fields(lex, func)?;
            if !fields.is_empty() {
                return Err(format!("unexpected non-empty args for 'rate()' function: {}", quoted_list(&fields)));
            }
            "rate()".to_owned()
        }
        "row_max" | "row_min" => {
            let args = parse_field_filters(lex, func)?;
            let src = &args[0];
            if is_wildcard_filter(src) {
                return Err(format!("the source field {} cannot be wildcard", quote(src)));
            }
            format!("{func}({}{})", q::token(src), rest_text(&args[1..]))
        }
        "uniq_values" | "values" => {
            let fields = parse_field_filters(lex, func)?;
            format!("{func}({}){}", q::field_filters(&fields), parse_limit_text(lex)?)
        }
        _ => format!("{func}({})", q::field_filters(&parse_field_filters(lex, func)?)),
    };
    Ok(Func { text, is_row })
}

/// `parseByStatsFields`.
fn parse_by_fields(lex: &mut Lexer) -> Result<Vec<ByField>> {
    if !lex.is_keyword(&["("]) {
        return Err("missing `(`".to_owned());
    }
    let mut fields = Vec::new();
    loop {
        lex.next_token();
        if lex.skip(&[")"]) {
            return Ok(fields);
        }
        let name = lex.next_compound_token_ext(&[":"]).map_err(|e| format!("cannot parse field name: {e}"))?;
        let name = if name.is_empty() { "_msg".to_owned() } else { name };
        let bucket = if lex.skip(&[":"]) { parse_bucket(lex, &quote(&name))? } else { String::new() };
        fields.push(ByField { name, bucket });
        if lex.skip(&[")"]) {
            return Ok(fields);
        }
        if !lex.is_keyword(&[","]) {
            return Err(format!("unexpected token: {}; expecting ',' or ')'", quote(&lex.token)));
        }
    }
}

/// The size and the offset of the buckets of the field `name`, which is quoted.
fn parse_bucket(lex: &mut Lexer, name: &str) -> Result<String> {
    let size = lex.next_compound_token().map_err(|e| format!("cannot parse bucket size for field {name}: {e}"))?;
    if size != "year" && size != "month" && !is_bucket_size(&size) {
        return Err(format!("cannot parse bucket size for field {name}: {}", quote(&size)));
    }
    let mut offset = String::new();
    if lex.skip(&["offset"]) {
        offset = lex.next_compound_token().map_err(|e| format!("cannot parse offset token for {name}: {e}"))?;
        if parse_bucket_number(&offset).is_none() {
            return Err(format!("cannot parse bucket offset for field {name}: {}", quote(&offset)));
        }
    }
    if size.is_empty() {
        return Ok(String::new());
    }
    Ok(if offset.is_empty() { format!(":{size}") } else { format!(":{size} offset {offset}") })
}

/// A number, a duration or a size in bytes.
fn parse_bucket_number(s: &str) -> Option<f64> {
    try_parse_float64(s)
        .or_else(|| try_parse_duration(s).map(|n| n as f64))
        .or_else(|| try_parse_bytes(s).map(|n| n as f64))
}

fn is_bucket_size(s: &str) -> bool {
    const UNITS: [(&str, i64); 8] = [
        ("nanosecond", 1),
        ("microsecond", NSECS_PER_MICROSECOND),
        ("millisecond", NSECS_PER_MILLISECOND),
        ("second", NSECS_PER_SECOND),
        ("minute", NSECS_PER_MINUTE),
        ("hour", NSECS_PER_HOUR),
        ("day", NSECS_PER_DAY),
        ("week", NSECS_PER_WEEK),
    ];
    UNITS.iter().any(|(name, _)| *name == s)
        || parse_bucket_number(s).map_or_else(|| try_parse_ipv4_mask(s).is_some(), |n| n > 0.0)
}

/// `running_stats` or `total_stats`.
#[derive(Clone, Debug)]
pub(crate) struct RunningStatsPipe {
    pub is_total: bool,
    pub by_fields: Vec<String>,
    /// The functions and the names of their results.
    funcs: Vec<(String, String)>,
}

impl RunningStatsPipe {
    pub fn result_names(&self) -> impl Iterator<Item = &str> {
        self.funcs.iter().map(|(_, name)| name.as_str())
    }
}

impl Display for RunningStatsPipe {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.is_total { "total_stats" } else { "running_stats" })?;
        if !self.by_fields.is_empty() {
            write!(f, " by ({})", q::field_names(&self.by_fields))?;
        }
        for (i, (func, name)) in self.funcs.iter().enumerate() {
            write!(f, "{}{func} as {}", if i > 0 { ", " } else { " " }, q::token(name))?;
        }
        Ok(())
    }
}

pub(crate) fn parse_running_stats(lex: &mut Lexer, is_total: bool) -> Result<Pipe> {
    let mut by_fields = Vec::new();
    if lex.is_keyword(&["by", "("]) {
        lex.skip(&["by"]);
        by_fields = parse_names_in_parens(lex).map_err(|e| format!("cannot parse 'by' clause: {e}"))?;
    }
    let mut funcs: Vec<(String, String)> = Vec::new();
    loop {
        let func = parse_func(lex, RUNNING_STATS_FUNCS, parse_running_func)?;
        let name = if lex.is_keyword(&[","]) || lex.is_query_part_trailer() {
            func.text.clone()
        } else {
            parse_result_name(lex, &func)?
        };
        let func = func.text;
        if let Some((prev, _)) = funcs.iter().find(|(_, other)| *other == name) {
            return Err(format!("cannot use identical result name {} for [{prev}] and [{func}]", quote(&name)));
        }
        let done = lex.is_query_part_trailer();
        if !done && !lex.skip(&[","]) {
            return Err(format!("unexpected token {} after [{func}]; want ',', '|' or ')'", quote(&lex.token)));
        }
        funcs.push((func, name));
        if done {
            return Ok(Pipe::RunningStats(RunningStatsPipe { is_total, by_fields, funcs }));
        }
    }
}

fn parse_running_func(lex: &mut Lexer, func: &str) -> Result<Func> {
    if func != "first" && func != "last" {
        let text = format!("{func}({})", q::field_filters(&parse_field_filters(lex, func)?));
        return Ok(Func { text, is_row: false });
    }
    let args = parse_args(lex, func)?;
    let [name] = args.as_slice() else {
        return Err(format!(
            "unexpected number of args for the {func}() function; got {}; want 1; args: {}",
            args.len(),
            quoted_list(&args)
        ));
    };
    let mut text = format!("{func}({})", q::token(name));
    if lex.skip(&["offset"]) {
        let s = lex.take_token();
        let quoted = quote(name);
        let n: i64 = s.parse().map_err(|e: std::num::ParseIntError| {
            use std::num::IntErrorKind::{NegOverflow, PosOverflow};
            let is_range = matches!(e.kind(), NegOverflow | PosOverflow);
            let reason = if is_range { "value out of range" } else { "invalid syntax" };
            let s = quote(&s);
            format!("cannot parse offset={s} at {func}({quoted}): strconv.Atoi: parsing {s}: {reason}")
        })?;
        if n < 0 {
            return Err(format!("offset={n} cannot be negative at {func}({quoted})"));
        }
        if n > 0 {
            text += &format!(" offset {n}");
        }
    }
    Ok(Func { text, is_row: false })
}
