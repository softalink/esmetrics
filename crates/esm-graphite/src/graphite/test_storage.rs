//! An in-memory [`GraphiteStorage`] for tests.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use anyhow::Result;
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::promql::{QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet};
use esm_promql::searchutil::Deadline;
use esm_promql::storage::MetricName;
use esm_runtime::querytracer::Tracer;

use super::storage::{GraphiteStorage, MetricNameRow};

/// Returns all its series for every search and records the calls. `tag_value_suffixes`
/// works on the metric names.
#[derive(Default)]
pub(crate) struct TestStorage {
    pub series: Vec<(MetricName, Vec<i64>, Vec<f64>)>,
    pub calls: Mutex<Vec<String>>,
    /// The threads which have searched.
    pub search_threads: Mutex<HashSet<ThreadId>>,
    /// The stack which `search` and the series callbacks need, like a real storage.
    pub stack_pad: bool,
    pub partial: PartialResponse,
}

/// Fails with a stack overflow unless there is this much stack left.
#[inline(never)]
fn use_stack() {
    std::hint::black_box(&mut [0u8; 256 << 10]);
}

impl TestStorage {
    pub fn with_series(series: &[(&str, &[(i64, f64)])]) -> Arc<Self> {
        let series = series
            .iter()
            .map(|(name, samples)| {
                let mut parts = name.split(';');
                let mut mn = MetricName::default();
                mn.add_tag("__name__", parts.next().unwrap_or(""));
                for (k, v) in parts.filter_map(|t| t.split_once('=')) {
                    mn.add_tag(k, v);
                }
                let (ts, values) = samples.iter().copied().unzip();
                (mn, ts, values)
            })
            .collect();
        Arc::new(Self { series, ..Self::default() })
    }

    fn record(&self, call: String) {
        self.calls.lock().expect("lock").push(call);
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("lock").clone()
    }

    fn metric_groups(&self) -> impl Iterator<Item = String> + '_ {
        self.series.iter().map(|(mn, _, _)| String::from_utf8_lossy(&mn.metric_group).into_owned())
    }
}

struct Found(Vec<(MetricName, Vec<i64>, Vec<f64>)>, bool);

impl SeriesSet for Found {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn run_parallel(self: Box<Self>, _: &Tracer, f: &SeriesFn) -> Result<()> {
        let mut series = Series::default();
        for (mn, ts, values) in self.0 {
            series.metric_name = mn;
            series.timestamps = ts;
            series.values = values;
            if self.1 {
                use_stack();
            }
            f(&mut series, 0)?;
        }
        Ok(())
    }
}

impl QueryStorage for TestStorage {
    fn search(&self, _: &Tracer, sq: &SearchQuery, _: &Deadline, _: &PartialResponse) -> Result<Box<dyn SeriesSet>> {
        let filters: Vec<String> = sq.tag_filterss.iter().flatten().map(ToString::to_string).collect();
        self.search_threads.lock().expect("lock").insert(std::thread::current().id());
        self.record(format!("search {}", filters.join(",")));
        if self.stack_pad {
            use_stack();
        }
        Ok(Box::new(Found(self.series.clone(), self.stack_pad)))
    }

    fn max_workers(&self) -> usize {
        1
    }
}

impl GraphiteStorage for TestStorage {
    fn tenants(&self) -> QueryTenants {
        QueryTenants::for_tests()
    }

    fn partial(&self) -> &PartialResponse {
        &self.partial
    }

    fn label_values(&self, _: &Tracer, label: &str, _: &SearchQuery, _: usize, _: &Deadline) -> Result<Vec<String>> {
        self.record(format!("label_values {label}"));
        let mut names: Vec<String> = self.metric_groups().collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn graphite_tags(&self, _: &Tracer, filter: &str, limit: usize, _: &Deadline) -> Result<Vec<String>> {
        self.record(format!("graphite_tags {filter} {limit}"));
        Ok(vec!["name".to_owned(), "\"q\"".to_owned()])
    }

    fn graphite_tag_values(
        &self,
        _: &Tracer,
        tag: &str,
        filter: &str,
        limit: usize,
        _: &Deadline,
    ) -> Result<Vec<String>> {
        self.record(format!("graphite_tag_values {tag} {filter} {limit}"));
        Ok(vec!["a".to_owned(), "b".to_owned()])
    }

    fn tag_value_suffixes(
        &self,
        _: &Tracer,
        _: i64,
        _: i64,
        _: &str,
        prefix: &str,
        delimiter: u8,
        _: usize,
        _: &Deadline,
    ) -> Result<Vec<String>> {
        let mut suffixes: Vec<String> = self
            .metric_groups()
            .filter_map(|name| {
                let tail = name.strip_prefix(prefix)?;
                let end = tail.find(delimiter as char).map_or(tail.len(), |n| n + 1);
                Some(tail[..end].to_owned())
            })
            .collect();
        suffixes.sort();
        suffixes.dedup();
        Ok(suffixes)
    }

    fn search_metric_names(&self, _: &Tracer, sq: &SearchQuery, _: &Deadline) -> Result<Vec<MetricName>> {
        let filters: Vec<String> = sq.tag_filterss.iter().flatten().map(ToString::to_string).collect();
        self.record(format!("search_metric_names {}", filters.join(",")));
        Ok(self.series.iter().map(|(mn, _, _)| mn.clone()).collect())
    }

    fn delete_series(&self, _: &Tracer, sq: &SearchQuery, _: &Deadline) -> Result<usize> {
        let filters: Vec<String> = sq.tag_filterss.iter().flatten().map(ToString::to_string).collect();
        self.record(format!("delete_series {}", filters.join(",")));
        Ok(1)
    }

    fn register_metric_names(&self, _: &Tracer, rows: &[MetricNameRow], _: &Deadline) -> Result<()> {
        for row in rows {
            self.record(format!("register {:?}", row.labels));
        }
        Ok(())
    }
}
