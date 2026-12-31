//! The storage traits of the query engines: `QueryStorage` and `GraphiteStorage`.
use anyhow::{Context, Result};
use esm_graphite::graphite::{GraphiteStorage, MetricNameRow};
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::promql::{QueryStorage, SearchQuery as PromqlSearchQuery, SeriesSet};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::MetricName;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery};

use super::max_workers::max_workers;
use super::unpack::unmarshal_metric_name;
use super::{NetStorage, check_deadline, new_search_query};

fn to_search_query(sq: &PromqlSearchQuery) -> SearchQuery {
    new_search_query(&sq.tenants, sq.min_timestamp, sq.max_timestamp, &sq.tag_filterss, sq.max_metrics)
}

/// The Graphite API works with strings.
fn to_strings(values: Vec<Vec<u8>>) -> Vec<String> {
    let to_string = |v| String::from_utf8(v).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    values.into_iter().map(to_string).collect()
}

impl QueryStorage for NetStorage {
    fn search(
        &self,
        qt: &Tracer,
        sq: &PromqlSearchQuery,
        deadline: &Deadline,
        partial: &PartialResponse,
    ) -> Result<Box<dyn SeriesSet>> {
        Ok(Box::new(self.fetch(qt, &to_search_query(sq), deadline, partial, &sq.merge_label)?))
    }

    fn max_workers(&self) -> usize {
        max_workers()
    }
}

impl GraphiteStorage for NetStorage {
    fn tenants(&self) -> QueryTenants {
        self.graphite_tenants()
    }

    fn partial(&self) -> &PartialResponse {
        self.partial_response()
    }

    fn label_values(
        &self,
        qt: &Tracer,
        label_name: &str,
        sq: &PromqlSearchQuery,
        max_label_values: usize,
        deadline: &Deadline,
    ) -> Result<Vec<String>> {
        let sq = to_search_query(sq);
        NetStorage::label_values(self, qt, label_name, &sq, max_label_values, deadline).map(to_strings)
    }

    fn graphite_tags(&self, qt: &Tracer, filter: &str, limit: usize, deadline: &Deadline) -> Result<Vec<String>> {
        let message = format_args!("get graphite tags: filter={filter}, limit={limit}");
        Self::traced(qt, deadline, message, |qt, _| {
            check_deadline(deadline)?;
            let labels = to_strings(self.label_names(
                qt,
                &new_search_query(&self.graphite_tenants(), 0, 0, &[], 0),
                0,
                deadline,
            )?);
            filter_and_limit(substitute_name_label(labels), filter, limit)
        })
    }

    fn graphite_tag_values(
        &self,
        qt: &Tracer,
        tag_name: &str,
        filter: &str,
        limit: usize,
        deadline: &Deadline,
    ) -> Result<Vec<String>> {
        let message = format_args!("get graphite tag values for tagName={tag_name}, filter={filter}, limit={limit}");
        Self::traced(qt, deadline, message, |qt, _| {
            check_deadline(deadline)?;
            let label_name = if tag_name == "name" { "" } else { tag_name };
            let sq = new_search_query(&self.graphite_tenants(), 0, 0, &[], 0);
            let values = NetStorage::label_values(self, qt, label_name, &sq, 0, deadline)?;
            filter_and_limit(to_strings(values), filter, limit)
        })
    }

    fn tag_value_suffixes(
        &self,
        qt: &Tracer,
        min_timestamp: i64,
        max_timestamp: i64,
        tag_key: &str,
        tag_value_prefix: &str,
        delimiter: u8,
        max_suffixes: usize,
        deadline: &Deadline,
    ) -> Result<Vec<String>> {
        let tr = TimeRange { min_timestamp, max_timestamp };
        NetStorage::tag_value_suffixes(self, qt, tr, tag_key, tag_value_prefix, delimiter, max_suffixes, deadline)
            .map(to_strings)
    }

    fn search_metric_names(&self, qt: &Tracer, sq: &PromqlSearchQuery, deadline: &Deadline) -> Result<Vec<MetricName>> {
        let names = NetStorage::search_metric_names(self, qt, &to_search_query(sq), deadline)?;
        let unmarshal = |name: Vec<u8>| {
            let mut mn = MetricName::default();
            unmarshal_metric_name(&mut mn, &name).context("cannot unmarshal metric name")?;
            Ok(mn)
        };
        names.into_iter().map(unmarshal).collect()
    }

    fn delete_series(&self, qt: &Tracer, sq: &PromqlSearchQuery, deadline: &Deadline) -> Result<usize> {
        NetStorage::delete_series(self, qt, &to_search_query(sq), deadline)
    }

    fn register_metric_names(&self, qt: &Tracer, rows: &[MetricNameRow], deadline: &Deadline) -> Result<()> {
        let tenant = self.graphite_tenant();
        let to_row = |row: &MetricNameRow| {
            let mut metric_name_raw = Vec::new();
            let labels = row.labels.iter().map(|(name, value)| (name.as_bytes(), value.as_bytes()));
            marshal_metric_name_raw(&mut metric_name_raw, tenant, labels);
            MetricRow { metric_name_raw, timestamp: row.timestamp, value: 0.0 }
        };
        self.register_rows(qt, &rows.iter().map(to_row).collect::<Vec<_>>(), deadline)
    }
}

/// Substitutes `__name__` with `name` for Graphite compatibility, unless `name` exists already.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/942>
fn substitute_name_label(mut labels: Vec<String>) -> Vec<String> {
    if let Some(i) = labels.iter().position(|label| label == "__name__") {
        labels.remove(i);
        if let Err(i) = labels.binary_search_by(|label| label.as_str().cmp("name")) {
            labels.insert(i, "name".to_owned());
        }
    }
    labels
}

/// Leaves up to `limit` strings matching `filter`, which is anchored to the start as Graphite does.
/// See <https://github.com/graphite-project/graphite-web/blob/3ad279df5cb90b211953e39161df416e54a84948/webapp/graphite/tags/localdatabase.py#L157>
fn filter_and_limit(mut values: Vec<String>, filter: &str, limit: usize) -> Result<Vec<String>> {
    if !filter.is_empty() {
        let filter = format!("^(?:{filter})");
        let re = metricsql::compile_regexp(&filter)
            .with_context(|| format!("cannot parse regexp filter={}", Quoted(&filter)))?;
        values.retain(|v| re.is_match(v));
    }
    if limit > 0 {
        values.truncate(limit);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|&v| v.to_owned()).collect()
    }

    #[test]
    fn substitutes_name_label() {
        let f = |labels: &[&str], expected: &[&str]| {
            assert_eq!(substitute_name_label(strings(labels)), strings(expected));
        };
        f(&["a", "z"], &["a", "z"]);
        f(&["__name__", "a", "z"], &["a", "name", "z"]);
        f(&["__name__", "a", "name"], &["a", "name"]);
    }

    #[test]
    fn filters_and_limits() {
        let f = |filter: &str, limit, expected: &[&str]| {
            assert_eq!(filter_and_limit(strings(&["ab", "b", "ba"]), filter, limit).unwrap(), strings(expected));
        };
        f("", 0, &["ab", "b", "ba"]);
        f("", 2, &["ab", "b"]);
        f("b", 0, &["b", "ba"]);
        f("a|b", 1, &["ab"]);
        let err = filter_and_limit(Vec::new(), "(", 0).unwrap_err();
        assert!(err.to_string().starts_with(r#"cannot parse regexp filter="^(?:()""#), "{err}");
    }
}
