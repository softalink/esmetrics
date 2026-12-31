//! The printed form of queries.
use std::fmt::{Display, Formatter, Result};

use crate::filter::{FieldFilter, Filter};
use crate::prefixfilter::is_wildcard_filter;
use crate::query::{Query, QueryOptions};
use crate::quote as q;

impl Display for Filter {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        match self {
            Filter::And(filters) => {
                for (i, x) in filters.iter().enumerate() {
                    let sep = if i > 0 { " " } else { "" };
                    if matches!(x, Filter::Or(_)) {
                        write!(f, "{sep}({x})")?;
                    } else {
                        write!(f, "{sep}{x}")?;
                    }
                }
                Ok(())
            }
            Filter::Or(filters) => {
                for (i, x) in filters.iter().enumerate() {
                    write!(f, "{}{x}", if i > 0 { " or " } else { "" })?;
                }
                Ok(())
            }
            Filter::Not(x) if matches!(**x, Filter::And(_) | Filter::Or(_)) => write!(f, "!({x})"),
            Filter::Not(x) => write!(f, "!{x}"),
            Filter::Noop => f.write_str("*"),
            Filter::Field { name, filter } if is_wildcard_filter(name) => {
                write!(f, "{}:{filter}", q::field_filter(name))
            }
            Filter::Field { name, filter } => write!(f, "{}{filter}", q::field_name_prefix(name)),
            Filter::Time(t) => write!(f, "_time:{}", t.text),
            Filter::Stream(s) => write!(f, "{s}"),
            Filter::StreamIdQuery(query) => write!(f, "_stream_id:in({query})"),
            Filter::Text(s) => f.write_str(s),
        }
    }
}

impl Display for FieldFilter {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        match self {
            FieldFilter::Prefix(p) if p.is_empty() => f.write_str("*"),
            FieldFilter::Prefix(p) => write!(f, "{}*", q::token(p)),
            FieldFilter::Query { func, query } => write!(f, "{func}({query})"),
            FieldFilter::Text(s) => f.write_str(s),
        }
    }
}

impl Display for QueryOptions {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        if !self.need_print {
            return Ok(());
        }
        let mut a = Vec::new();
        if self.concurrency > 0 {
            a.push(format!("concurrency={}", self.concurrency));
        }
        if self.parallel_readers > 0 {
            a.push(format!("parallel_readers={}", self.parallel_readers));
        }
        if let Some(v) = self.ignore_global_time_filter {
            a.push(format!("ignore_global_time_filter={v}"));
        }
        if let Some(v) = self.allow_partial_response {
            a.push(format!("allow_partial_response={v}"));
        }
        if !self.time_offset_str.is_empty() {
            a.push(format!("time_offset={}", self.time_offset_str));
        }
        if let Some(filter) = &self.global_filter {
            a.push(format!("global_filter=({filter})"));
        }
        if a.is_empty() {
            return Ok(());
        }
        write!(f, "options({}) ", a.join(", "))
    }
}

impl Display for Query {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        write!(f, "{}{}", self.options, self.filter)?;
        self.pipes.iter().try_for_each(|p| write!(f, " | {p}"))
    }
}
