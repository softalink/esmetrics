//! Port of `app/vmselect/querystats`: the top queries of `/api/v1/status/top_queries`.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::LazyLock;
use std::time::Duration;

use esm_runtime::flagutil::{Bytes, FlagValue};
use esm_runtime::{clock, flag, gofmt, infof};
use esm_util::stringsutil::json_string;
use parking_lot::Mutex;

use crate::gocompat::sort::sort_slice;
use crate::product::{QueryOwner, Tenant};

flag!(pub LAST_QUERIES_COUNT: i64, "search.queryStats.lastQueriesCount", 20000,
    "Query stats for /api/v1/status/top_queries is tracked on this number of last queries. Zero value disables query stats tracking");
flag!(pub MIN_QUERY_DURATION: Duration, "search.queryStats.minQueryDuration", Duration::from_millis(1),
    "The minimum duration for queries to track in query stats at /api/v1/status/top_queries. Queries with lower duration are ignored in query stats");
flag!(pub MIN_QUERY_MEMORY_USAGE: Bytes, "search.queryStats.minQueryMemoryUsage", Bytes::new(1024),
    "The minimum memory bytes consumption for queries to track in query stats at /api/v1/status/top_queries. Queries with lower memory bytes consumption are ignored in query stats");

static TRACKER: LazyLock<QueryStatsTracker> = LazyLock::new(QueryStatsTracker::from_flags);

/// Whether query stats tracking is enabled.
pub fn enabled() -> bool {
    *LAST_QUERIES_COUNT.get() > 0
}

/// Registers a finished query over `time_range_msecs`, which started at `start_nanos` as
/// returned by [`clock::monotonic_nanos`].
pub(crate) fn register_query(
    owner: QueryOwner,
    query: &str,
    time_range_msecs: i64,
    start_nanos: i64,
    memory_usage: i64,
) {
    TRACKER.register_query(owner, query, time_range_msecs, start_nanos, memory_usage);
}

/// Writes the query stats as JSON, for the queries of `tenant` if it is set.
pub fn write_json_query_stats(w: &mut String, top_n: usize, max_lifetime: Duration, tenant: Option<Tenant>) {
    TRACKER.write_json(w, top_n, &Filter { max_lifetime, tenant });
}

/// Which queries are counted.
struct Filter {
    max_lifetime: Duration,
    tenant: Option<Tenant>,
}

#[derive(Clone, Default)]
struct Record {
    owner: QueryOwner,
    query: String,
    time_range_secs: i64,
    register_nanos: i64,
    duration_nanos: i64,
    memory_usage: i64,
}

#[derive(Default)]
struct Ring {
    a: Vec<Record>,
    next_idx: usize,
}

struct QueryStatsTracker {
    ring: Mutex<Ring>,
}

/// The totals of the records with the same query and time range.
struct Total {
    owner: QueryOwner,
    query: String,
    time_range_secs: i64,
    count: i64,
    duration_nanos: i64,
    memory_usage: i64,
}

impl QueryStatsTracker {
    fn new(records_count: usize) -> Self {
        Self { ring: Mutex::new(Ring { a: vec![Record::default(); records_count.max(1)], next_idx: 0 }) }
    }

    fn from_flags() -> Self {
        let n = *LAST_QUERIES_COUNT.get();
        if n > 0 {
            infof!(
                "enabled query stats tracking at `/api/v1/status/top_queries` with -search.queryStats.lastQueriesCount={}, -search.queryStats.minQueryDuration={}, -search.queryStats.minQueryMemoryUsage={}",
                n,
                gofmt::format_duration(*MIN_QUERY_DURATION.get()),
                MIN_QUERY_MEMORY_USAGE.get().to_flag_string()
            );
        }
        Self::new(usize::try_from(n).unwrap_or(0))
    }

    fn register_query(
        &self,
        owner: QueryOwner,
        query: &str,
        time_range_msecs: i64,
        start_nanos: i64,
        memory_usage: i64,
    ) {
        let register_nanos = clock::monotonic_nanos();
        let duration_nanos = register_nanos.saturating_sub(start_nanos);
        if i128::from(duration_nanos) < MIN_QUERY_DURATION.get().as_nanos() as i128 {
            return;
        }
        // As in Go, the memory of multi-tenant queries isn't tracked.
        let memory_usage = if owner.is_multi_tenant() { 0 } else { memory_usage };
        if !owner.is_multi_tenant() && memory_usage < MIN_QUERY_MEMORY_USAGE.get().int_n() as i64 {
            return;
        }
        let mut ring = self.ring.lock();
        let idx = if ring.next_idx >= ring.a.len() { 0 } else { ring.next_idx };
        ring.next_idx = idx + 1;
        let r = &mut ring.a[idx];
        r.owner = owner;
        r.query.clear();
        r.query.push_str(query);
        r.time_range_secs = time_range_msecs / 1000;
        r.register_nanos = register_nanos;
        r.duration_nanos = duration_nanos;
        r.memory_usage = memory_usage;
    }

    fn totals(&self, filter: &Filter) -> Vec<Total> {
        let now = clock::monotonic_nanos();
        let mut totals: Vec<Total> = Vec::new();
        let ring = self.ring.lock();
        let mut index: HashMap<(QueryOwner, &str, i64), usize> = HashMap::new();
        for r in &ring.a {
            if r.query.is_empty() || i128::from(now - r.register_nanos) > filter.max_lifetime.as_nanos() as i128 {
                continue;
            }
            if filter.tenant.is_some_and(|t| !r.owner.is(t)) {
                continue;
            }
            let i = *index.entry((r.owner, &r.query, r.time_range_secs)).or_insert_with(|| {
                totals.push(Total {
                    owner: r.owner,
                    query: r.query.clone(),
                    time_range_secs: r.time_range_secs,
                    count: 0,
                    duration_nanos: 0,
                    memory_usage: 0,
                });
                totals.len() - 1
            });
            let t = &mut totals[i];
            t.count += 1;
            t.duration_nanos = t.duration_nanos.saturating_add(r.duration_nanos);
            t.memory_usage = t.memory_usage.wrapping_add(r.memory_usage);
        }
        totals
    }

    /// Writes `"name":[...]` with the `top_n` totals of the largest `rank`.
    fn write_top(
        &self,
        w: &mut String,
        name: &str,
        top_n: usize,
        filter: &Filter,
        rank: fn(&Total) -> i64,
        field: fn(&Total) -> String,
    ) {
        let mut totals = self.totals(filter);
        sort_slice(&mut totals, |a, b| rank(a) > rank(b));
        totals.truncate(top_n);
        // Writing to a String cannot fail.
        let _ = write!(w, r#""{name}":["#);
        for (i, t) in totals.iter().enumerate() {
            if i > 0 {
                w.push(',');
            }
            let (ids, end) = t.owner.top_query_fields(name);
            let _ = write!(
                w,
                r#"{{{ids}"query":{},"timeRangeSeconds":{},{}"count":{}{end}}}"#,
                json_string(&t.query),
                t.time_range_secs,
                field(t),
                t.count
            );
        }
        w.push(']');
    }

    fn write_json(&self, w: &mut String, top_n: usize, filter: &Filter) {
        let _ = write!(w, r#"{{"topN":"{top_n}","maxLifetime":"{}","#, gofmt::format_duration(filter.max_lifetime));
        let _ = write!(w, r#""search.queryStats.lastQueriesCount":{},"#, LAST_QUERIES_COUNT.get());
        let _ = write!(
            w,
            r#""search.queryStats.minQueryDuration":"{}","#,
            gofmt::format_duration(*MIN_QUERY_DURATION.get())
        );
        let _ = write!(
            w,
            r#""search.queryStats.minQueryMemoryUsage":"{}","#,
            MIN_QUERY_MEMORY_USAGE.get().to_flag_string()
        );
        self.write_top(w, "topByCount", top_n, filter, |t| t.count, |_| String::new());
        w.push(',');
        self.write_top(
            w,
            "topByAvgDuration",
            top_n,
            filter,
            |t| t.duration_nanos / t.count,
            |t| {
                let secs = (t.duration_nanos / t.count) as f64 / 1e9;
                format!(r#""avgDurationSeconds":{secs:.3},"#)
            },
        );
        w.push(',');
        self.write_top(
            w,
            "topBySumDuration",
            top_n,
            filter,
            |t| t.duration_nanos,
            |t| {
                let secs = t.duration_nanos as f64 / 1e9;
                format!(r#""sumDurationSeconds":{secs:.3},"#)
            },
        );
        w.push(',');
        self.write_top(
            w,
            "topByAvgMemoryUsage",
            top_n,
            filter,
            |t| t.memory_usage / t.count,
            |t| format!(r#""avgMemoryBytes":{},"#, t.memory_usage / t.count),
        );
        w.push('}');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go has no tests for this package.
    #[test]
    fn writes_tracked_queries_as_json() {
        let t = QueryStatsTracker::new(2);
        let start = clock::monotonic_nanos() - 2_000_000_000;
        let owner = QueryOwner::default();
        for q in ["a", "b", "b"] {
            t.register_query(owner, q, 60_000, start, 4096);
        }
        t.register_query(owner, "too small", 0, start, 1);
        let mut w = String::new();
        t.write_json(&mut w, 1, &Filter { max_lifetime: Duration::from_secs(3600), tenant: None });
        assert!(w.starts_with(r#"{"topN":"1","maxLifetime":"1h0m0s","#), "{w}");
        let (ids, end) = owner.top_query_fields("topByCount");
        let count = format!(r#""topByCount":[{{{ids}"query":"b","timeRangeSeconds":60,"count":2{end}}}]"#);
        assert!(w.contains(&count), "{w}");
        assert!(w.ends_with(&format!(r#""avgMemoryBytes":4096,"count":2{end}}}]}}"#)), "{w}");
    }
}
