//! The tests which need several tenants, and the parts of Go's tests which only the cluster version has.
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use esm_runtime::clock;
use esm_runtime::querytracer::Tracer;
use metricsql::{Expr, FuncExpr, LabelFilter, MetricExpr};

use crate::product::{PartialResponse, QueryTenants, Tenant};
use crate::promql::rollup_result_cache::tests::TEST_LOCK;
use crate::promql::rollup_result_cache::{global, init_rollup_result_cache, reset_rollup_result_cache};
use crate::promql::timeseries::{marshal_timeseries_fast, unmarshal_timeseries_fast};
use crate::promql::{
    EvalConfig, QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet, Timeseries, active_queries, exec,
};
use crate::querystats;
use crate::searchutil::Deadline;
use crate::storage::{MetricName, Tag};

fn tenant(account_id: u32, project_id: u32) -> Tenant {
    Tenant { account_id, project_id }
}

fn single(account_id: u32, project_id: u32) -> QueryTenants {
    QueryTenants::Single(tenant(account_id, project_id))
}

fn tracer() -> Tracer {
    Tracer::new(false, format_args!(""))
}

fn series(tenant: Tenant, timestamps: &[i64], values: &[f64]) -> Timeseries {
    let metric_name = MetricName { tenant, ..MetricName::default() };
    Timeseries { metric_name, values: values.to_vec(), timestamps: timestamps.into() }
}

fn check_equal(got: &[Timeseries], want: &[Timeseries]) {
    assert_eq!(got.len(), want.len());
    for (a, b) in got.iter().zip(want) {
        assert_eq!((&a.metric_name, &a.values, &a.timestamps), (&b.metric_name, &b.values, &b.timestamps));
    }
}

/// The rows of `TestMarshalTimeseriesFast` with tenants.
#[test]
fn marshal_timeseries_fast_with_tenants() {
    let mn = |tenant, group: &str, tags: &[(&str, &str)]| MetricName {
        tenant,
        metric_group: group.into(),
        tags: tags.iter().map(|(k, v)| Tag { key: (*k).into(), value: (*v).into() }).collect(),
    };
    let ts = |metric_name, values: &[f64], timestamps: &[i64]| Timeseries {
        metric_name,
        values: values.to_vec(),
        timestamps: timestamps.into(),
    };
    let f = |mut tss: Vec<Timeseries>| {
        let mut data = Vec::new();
        marshal_timeseries_fast(&mut data, &mut tss, 1_000_000_000, 10);
        check_equal(&unmarshal_timeseries_fast(&data).unwrap(), &tss);
    };
    let tags = [("tag1", "value1"), ("tag2", "value2")];
    f(vec![ts(mn(Tenant::default(), "", &[]), &[], &[])]);
    f(vec![ts(mn(tenant(8934, 8984), "foobar", &tags), &[1.0, 2.0, 3.234], &[10, 20, 30])]);
    f(vec![
        ts(mn(tenant(898, 9_899_889), "foobar", &tags), &[1.0, 2.34, -33.0], &[-10, 0, 10]),
        ts(mn(Tenant::default(), "baz", &[("tag12", "value13")]), &[4.0, 1.0, 2.34], &[-10, 0, 10]),
    ]);
}

fn config(tenants: QueryTenants) -> EvalConfig {
    EvalConfig {
        start: 1000,
        end: 2000,
        step: 200,
        max_points_per_series: 10_000,
        may_cache: true,
        ..EvalConfig::new(tenants)
    }
}

fn cached_expr() -> Expr {
    let mut me = MetricExpr::default();
    me.label_filterss =
        vec![vec![LabelFilter { label: "aaa".into(), value: "xxx".into(), is_negative: false, is_regexp: false }]];
    Expr::Func(FuncExpr { name: "foo".to_owned(), args: vec![Expr::Metric(me)], ..Default::default() })
}

/// "multi-tenant cache can be retrieved" of `TestRollupResultCache`.
#[test]
fn rollup_result_cache_multi_tenant() {
    let _lock = TEST_LOCK.lock();
    init_rollup_result_cache("");
    reset_rollup_result_cache();
    let tenants = [tenant(0, 0), tenant(0, 1), tenant(1, 1)];
    let mut golden: Vec<_> = tenants.iter().map(|&t| series(t, &[800, 1000, 1200], &[0.0, 1.0, 2.0])).collect();
    let ec = EvalConfig { start: 800, ..config(QueryTenants::Multi(tenants.into())) };
    global().put_series(&tracer(), &ec, &cached_expr(), 456, &mut golden);
    let (tss, new_start) = global().get_series(&tracer(), &ec, &cached_expr(), 456);
    assert_eq!(new_start, 1400);
    check_equal(&tss, &golden);
}

#[test]
fn rollup_result_cache_keeps_tenants_apart() {
    let _lock = TEST_LOCK.lock();
    init_rollup_result_cache("");
    reset_rollup_result_cache();
    let all = [single(1, 2), single(2, 1), single(1, 0), single(0, 1), QueryTenants::Multi([tenant(1, 2)].into())];
    let (cache, qt, expr) = (global(), tracer(), cached_expr());
    for (i, tenants) in all.iter().enumerate() {
        let ec = config(tenants.clone());
        assert!(cache.get_series(&qt, &ec, &expr, 456).0.is_empty(), "{tenants:?}");
        assert!(cache.get_instant_values(&qt, &ec, &expr, 456).is_empty(), "{tenants:?}");
        let v = i as f64;
        cache.put_series(&qt, &ec, &expr, 456, &mut [series(Tenant::default(), &[1000, 1200], &[v, v])]);
        cache.put_instant_values(&qt, &ec, &expr, 456, &mut [series(Tenant::default(), &[1000], &[v])]);
    }
    for (i, tenants) in all.iter().enumerate() {
        let ec = config(tenants.clone());
        assert_eq!(cache.get_series(&qt, &ec, &expr, 456).0[0].values, [i as f64; 2]);
        assert_eq!(cache.get_instant_values(&qt, &ec, &expr, 456)[0].values, [i as f64]);
    }
    cache.delete_instant_values(&qt, &config(all[0].clone()), &expr, 456);
    assert!(cache.get_instant_values(&qt, &config(all[0].clone()), &expr, 456).is_empty());
    assert_eq!(cache.get_instant_values(&qt, &config(all[1].clone()), &expr, 456).len(), 1);
}

#[test]
fn keys_of_multi_tenant_queries_differ_from_the_ones_of_a_tenant() {
    let key = |tenants: &QueryTenants, rest: &[u8]| {
        let mut key = vec![11, 1];
        tenants.marshal_cache_key(&mut key);
        key.extend_from_slice(rest);
        key
    };
    // The bytes of the tenant 1:2 at the start of the rest of a key.
    let rest = [0, 0, 0, 1, 0, 0, 0, 2, 7];
    assert_ne!(key(&QueryTenants::Multi([].into()), &rest), key(&single(1, 2), &rest[8..]));
}

/// Returns a series with the account id of the tenant as its value, and counts the searches.
struct TenantStorage {
    is_partial: bool,
    searches: std::sync::atomic::AtomicUsize,
}

struct TenantSeries(Tenant, i64, i64);

impl SeriesSet for TenantSeries {
    fn len(&self) -> usize {
        1
    }

    fn run_parallel(self: Box<Self>, _: &Tracer, f: &SeriesFn) -> Result<()> {
        let timestamps: Vec<i64> = (self.1 / 10_000..=self.2 / 10_000).map(|i| i * 10_000).collect();
        let values = vec![f64::from(self.0.account_id); timestamps.len()];
        let metric_name = MetricName { tenant: self.0, metric_group: b"m".to_vec(), ..MetricName::default() };
        f(&mut Series { metric_name, values, timestamps }, 0)
    }
}

impl QueryStorage for TenantStorage {
    fn search(
        &self,
        _: &Tracer,
        sq: &SearchQuery,
        _: &Deadline,
        partial: &PartialResponse,
    ) -> Result<Box<dyn SeriesSet>> {
        self.searches.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.is_partial {
            partial.set();
        }
        let QueryTenants::Single(tenant) = sq.tenants else { panic!("unexpected tenants") };
        Ok(Box::new(TenantSeries(tenant, sq.min_timestamp, sq.max_timestamp)))
    }

    fn max_workers(&self) -> usize {
        1
    }
}

/// Returns the values of the only series and whether the response is partial.
fn run(storage: &Arc<TenantStorage>, tenants: QueryTenants, q: &str, window: i64) -> (Vec<f64>, bool) {
    let end = (clock::now_secs() as i64 - 3600) / 60 * 60_000;
    let ec = EvalConfig {
        start: end - window,
        end,
        step: 60_000,
        max_points_per_series: 10_000,
        round_digits: 100,
        may_cache: true,
        storage: Some(storage.clone()),
        ..EvalConfig::new(tenants)
    };
    let rv = exec(&tracer(), &ec, q, false).unwrap();
    assert_eq!(rv.len(), 1);
    (rv[0].values.clone(), ec.partial.is_set())
}

#[test]
fn queries_of_tenants_do_not_share_results() {
    let _lock = TEST_LOCK.lock();
    init_rollup_result_cache("");
    let storage = Arc::new(TenantStorage { is_partial: false, searches: Default::default() });
    for (q, window) in [("max_over_time(m[5m])", 600_000), ("max_over_time(m[4h])", 0)] {
        let searches = || storage.searches.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..2 {
            for account in [1, 2] {
                let (values, is_partial) = run(&storage, single(account, 0), q, window);
                assert!(values.iter().all(|&v| v == f64::from(account)) && !is_partial, "{q}: {values:?}");
            }
        }
        // The second round comes from the cache.
        let before = searches();
        run(&storage, single(1, 0), q, window);
        assert_eq!(searches(), before, "{q}");
    }
}

#[test]
fn partial_results_are_not_cached() {
    let _lock = TEST_LOCK.lock();
    for (q, window) in [
        ("max_over_time(m[5m])", 600_000),
        ("max_over_time(m[4h])", 0),
        ("max_over_time(m[5m]) @ end()", 600_000),
        ("sum(max_over_time(m[5m] offset 1m)) + 1", 600_000),
        ("max_over_time((m + 1)[5m:1m])", 600_000),
    ] {
        init_rollup_result_cache("");
        let partial = Arc::new(TenantStorage { is_partial: true, searches: Default::default() });
        assert!(run(&partial, single(1, 0), q, window).1, "{q}");
        let full = Arc::new(TenantStorage { is_partial: false, searches: Default::default() });
        assert!(!run(&full, single(1, 0), q, window).1, "{q}");
        assert!(full.searches.load(std::sync::atomic::Ordering::Relaxed) > 0, "{q}");
    }
}

#[test]
fn lists_the_queries_of_tenants() {
    let multi = QueryTenants::Multi([tenant(5, 6)].into());
    let _active: Vec<_> = [single(77, 1), single(78, 0), multi.clone()]
        .map(|tenants| active_queries::add(&config(tenants.clone()), &format!("q{tenants:?}")))
        .into();
    let active = |tenant| {
        let mut w = String::new();
        active_queries::write_active_queries_json(&mut w, tenant);
        w
    };
    let own = active(Some(tenant(77, 1)));
    assert!(own.contains(r#","account_id":"77","project_id":"1","query":"#), "{own}");
    assert!(own.ends_with(r#""start":1000,"end":2000,"step":200,"is_multitenant":false}]}"#), "{own}");
    assert_eq!(own.matches("duration").count(), 1, "{own}");
    let all = active(None);
    assert!(all.contains(r#""account_id":"78","project_id":"0""#) && all.contains(r#""is_multitenant":true"#), "{all}");
    assert_eq!(active(Some(tenant(5, 6))), r#"{"status":"ok","data":[]}"#);

    let start = clock::monotonic_nanos() - 2_000_000_000;
    querystats::register_query(single(77, 1).owner(), "top77", 60_000, start, 4096);
    querystats::register_query(multi.owner(), "topmulti", 60_000, start, 0);
    let top = |tenant| {
        let mut w = String::new();
        querystats::write_json_query_stats(&mut w, 100, Duration::from_secs(3600), tenant);
        w
    };
    let own = top(Some(tenant(77, 1)));
    let want = r#""topByCount":[{"accountID":77,"projectID":1,"query":"top77","timeRangeSeconds":60,"count":1,"multiTenant":false}]"#;
    assert!(own.contains(want) && !own.contains("topmulti"), "{own}");
    assert!(own.contains(r#","count":1,"multiTenant": false}],"topBySumDuration""#), "{own}");
    assert!(own.contains(r#""avgMemoryBytes":4096,"count":1,"multiTenant":false}"#), "{own}");
    let all = top(None);
    assert!(all.contains(r#""query":"topmulti","timeRangeSeconds":60,"count":1,"multiTenant":true"#), "{all}");
    assert!(!top(Some(tenant(77, 2))).contains("top77"));
}
