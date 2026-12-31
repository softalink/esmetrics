//! The filters of a query.
use std::sync::Arc;

use crate::query::Query;
use crate::stream_filter::StreamFilter;

#[derive(Clone, Debug)]
pub(crate) enum Filter {
    And(Vec<Filter>),
    Or(Vec<Filter>),
    Not(Box<Filter>),
    /// Matches everything.
    Noop,
    /// `filterGeneric`: a filter on the values of a field. The field may be a prefix with `*`.
    Field {
        name: String,
        filter: FieldFilter,
    },
    Time(TimeFilter),
    Stream(StreamFilter),
    /// `_stream_id:in(query)`.
    StreamIdQuery(Box<Query>),
    /// Any other filter, as it is printed.
    Text(String),
}

#[derive(Clone, Debug)]
pub(crate) enum FieldFilter {
    /// `prefix*`.
    Prefix(String),
    /// A function such as `in` with the results of a query as its arguments.
    Query { func: &'static str, query: Box<Query> },
    /// Any other filter, as it is printed.
    Text(String),
}

/// `_time:...` with both limits included, in nanoseconds. The extreme values mean no limit.
#[derive(Clone, Debug)]
pub(crate) struct TimeFilter {
    pub min: i64,
    pub max: i64,
    pub text: String,
}

impl Filter {
    /// `newFilterGeneric`.
    pub fn field(name: &str, filter: FieldFilter) -> Filter {
        let name = if name.is_empty() { "_msg" } else { name }.to_owned();
        Filter::Field { name, filter }
    }

    pub fn text(name: &str, text: String) -> Filter {
        Filter::field(name, FieldFilter::Text(text))
    }

    pub fn prefix(name: &str, prefix: String) -> Filter {
        Filter::field(name, FieldFilter::Prefix(prefix))
    }

    /// Whether it is `*` for the message field.
    pub fn is_star(&self) -> bool {
        matches!(self, Filter::Field { name, filter: FieldFilter::Prefix(p) } if name == "_msg" && p.is_empty())
    }

    /// Calls `f` for the queries inside the filter.
    pub fn visit_queries(&mut self, f: &mut dyn FnMut(&mut Query)) {
        match self {
            Filter::And(filters) | Filter::Or(filters) => filters.iter_mut().for_each(|x| x.visit_queries(f)),
            Filter::Not(filter) => filter.visit_queries(f),
            Filter::StreamIdQuery(query) | Filter::Field { filter: FieldFilter::Query { query, .. }, .. } => {
                query.visit(f);
            }
            _ => {}
        }
    }

    /// `getFilterTimeRange`.
    pub fn time_range(&self) -> (i64, i64) {
        let filters = match self {
            Filter::And(filters) => filters.as_slice(),
            _ => std::slice::from_ref(self),
        };
        filters.iter().fold((i64::MIN, i64::MAX), |(min, max), f| match f {
            Filter::Time(t) => (min.max(t.min), max.min(t.max)),
            _ => (min, max),
        })
    }
}

/// The filter applied to a query and all its subqueries, shared by their options.
pub(crate) type SharedFilter = Arc<Filter>;
