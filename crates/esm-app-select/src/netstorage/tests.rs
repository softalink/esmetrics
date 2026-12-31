use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::anyhow;
use esm_promql::promql::{CanceledError, Series, SeriesSet};
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::storage::tsdb::{OpenOptions, Storage};
use esm_storage::storage::{MetricRow, Sample};
use esm_storage::tenant::Tenant;
use parking_lot::Mutex;

use super::*;

/// 2026-01-01T00:00:00Z
const START: i64 = 1_767_225_600_000;

type Samples = Vec<(i64, f64)>;

struct TestStorage {
    vms: Arc<VMStorage>,
    ns: NetStorage,
    _dir: tempfile::TempDir,
}

impl TestStorage {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The retention is unlimited.
        let s = Storage::must_open(dir.path(), OpenOptions::default());
        let vms = Arc::new(VMStorage::new(s, 1, Arc::new(|_, _| {})));
        Self { ns: NetStorage::new(Arc::clone(&vms)), vms, _dir: dir }
    }

    /// Adds a sample per series and timestamp to a separate part.
    fn add(&self, series: std::ops::Range<usize>, timestamps: impl Iterator<Item = i64> + Clone) {
        let mut ins = self.vms.rows_inserter().unwrap();
        for i in series {
            let mut labels = Vec::new();
            marshal_metric_name_raw(&mut labels, Tenant {}, [(&b"id"[..], format!("{i:05}").as_bytes())]);
            let sample = |timestamp| Sample { metric_group: b"m", timestamp, value: value(i, timestamp) };
            ins.add(&labels, &timestamps.clone().map(sample).collect::<Vec<_>>());
        }
        drop(ins);
        self.vms.debug_flush();
    }

    fn search(&self, start: i64, end: i64) -> Results {
        self.ns.process_search_query(&Tracer::default(), &query(start, end), &Deadline::default()).unwrap()
    }
}

impl Drop for TestStorage {
    fn drop(&mut self) {
        self.vms.stop();
    }
}

fn value(series: usize, timestamp: i64) -> f64 {
    (series as i64 * 1000 + (timestamp / 1000) % 977) as f64 / 10.0
}

fn query(start: i64, end: i64) -> SearchQuery {
    new_search_query(
        &QueryTenants {},
        start,
        end,
        &[vec![TagFilter { value: b"m".to_vec(), ..TagFilter::default() }]],
        0,
    )
}

fn id(mn: &esm_promql::storage::MetricName) -> usize {
    assert_eq!(mn.metric_group, b"m");
    std::str::from_utf8(mn.get_tag_value("id")).unwrap().parse().unwrap()
}

fn collect(rss: Results) -> BTreeMap<usize, Samples> {
    let got = Mutex::new(BTreeMap::new());
    let f = |rs: &mut Series, _: usize| {
        let samples = rs.timestamps.iter().copied().zip(rs.values.iter().copied()).collect();
        assert!(got.lock().insert(id(&rs.metric_name), samples).is_none(), "duplicate series");
        Ok(())
    };
    Box::new(rss).run_parallel(&Tracer::default(), &f).unwrap();
    got.into_inner()
}

fn expected(series: usize, mut timestamps: Vec<i64>, start: i64, end: i64) -> Samples {
    timestamps.sort_unstable();
    timestamps.into_iter().filter(|ts| (start..=end).contains(ts)).map(|ts| (ts, value(series, ts))).collect()
}

#[test]
fn reads_series_from_many_blocks() {
    let s = TestStorage::new();
    // More samples than fit a block, then a part following it, and a part overlapping with both.
    let first = (0..20_000).map(|i| START + i * 1000);
    let next = (20_000..21_000).map(|i| START + i * 1000);
    let overlapping = (0..300).map(|i| START + 500 + i * 70_000);
    s.add(0..20, first.clone());
    s.add(0..15, next.clone());
    s.add(5..10, overlapping.clone());
    for (start, end) in [
        (START, START + 30_000_000),
        (START + 10_000_500, START + 20_400_000),
        (START + 20_500_000, START + 30_000_000),
        (START + 5000, START + 5000),
    ] {
        let rss = s.search(start, end);
        assert_eq!(rss.found.len(), if start > START + 20_000_000 { 15 } else { 20 });
        let got = collect(rss);
        for i in 0..20 {
            let mut timestamps: Vec<i64> = first.clone().collect();
            timestamps.extend(next.clone().filter(|_| i < 15));
            timestamps.extend(overlapping.clone().filter(|_| (5..10).contains(&i)));
            let want = expected(i, timestamps, start, end);
            assert_eq!(got.get(&i).cloned().unwrap_or_default(), want, "series {i} on [{start}..{end}]");
        }
    }
    assert!(collect(s.search(START - 2000, START - 1000)).is_empty());
}

/// `merge_latest_label` over data in several blocks and parts.
#[test]
fn applies_series_updates() {
    let s = TestStorage::new();
    let add = |id: &str, rev: &str, samples: &[(i64, f64)]| {
        let mut labels = Vec::new();
        marshal_metric_name_raw(&mut labels, Tenant {}, [(&b"id"[..], id.as_bytes()), (b"rev", rev.as_bytes())]);
        let sample = |&(t, value): &(i64, f64)| Sample { metric_group: b"m", timestamp: START + t * 1000, value };
        let mut ins = s.vms.rows_inserter().unwrap();
        ins.add(&labels, &samples.iter().map(sample).collect::<Vec<_>>());
        drop(ins);
        s.vms.debug_flush();
    };
    let search = |start: i64, end: i64, label: &str| {
        let sq = query(START + start * 1000, START + end * 1000);
        s.ns.fetch(&Tracer::default(), &sq, &Deadline::default(), &PartialResponse {}, label)
    };
    let samples = |from: i64, to: i64, value: f64| (from..=to).map(|t| (t, value)).collect::<Vec<_>>();
    let want = |samples: &[(i64, f64)]| samples.iter().map(|&(t, v)| (START + t * 1000, v)).collect::<Vec<_>>();

    // Three blocks in two parts.
    add("1", "", &samples(0, 9_999, 0.0));
    add("1", "", &samples(10_000, 10_010, 0.0));
    // The revisions are numbers. An update consists of two parts, and everything between its samples is replaced.
    add("1", "10", &samples(8_005, 8_006, 10.0));
    add("1", "9", &samples(8_000, 8_010, 9.0));
    add("1", "-1", &[(5, -1.0)]);
    add("1", "-1", &[(8, -1.0)]);
    // An update after the end of the series, a series without updates, and an update without a series.
    add("1", "11", &[(10_012, 11.0)]);
    add("2", "", &samples(0, 2, 2.0));
    add("3", "1", &samples(0, 2, 3.0));

    let rss = search(0, 20_000, "rev").unwrap();
    assert_eq!((rss.found.len(), rss.found.samples), (2, 10_011 + 2 + 11 + 2 + 1 + 3 + 3));
    let got = collect(rss);
    let updated = [
        samples(0, 4, 0.0),
        vec![(5, -1.0), (8, -1.0)],
        samples(9, 7_999, 0.0),
        samples(8_000, 8_004, 9.0),
        samples(8_005, 8_006, 10.0),
        samples(8_007, 8_010, 9.0),
        samples(8_011, 10_010, 0.0),
        vec![(10_012, 11.0)],
    ];
    assert_eq!(got.keys().copied().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(got[&1], want(&updated.concat()));
    assert_eq!(got[&2], want(&samples(0, 2, 2.0)));

    // The deadline is checked for every update, since there may be many of them for a series.
    let mut rss = search(0, 4, "rev").unwrap();
    rss.deadline = Deadline::new(0, std::time::Duration::from_secs(1), "");
    let mut b = unpack::Buffers::get();
    let updated = (0..rss.found.len()).filter(|&i| rss.unpack(i, &mut b).is_err()).count();
    assert_eq!(updated, 0, "no update has samples there");
    let mut rss = search(0, 5, "rev").unwrap();
    rss.deadline = Deadline::new(0, std::time::Duration::from_secs(1), "");
    let updated = (0..rss.found.len()).filter(|&i| rss.unpack(i, &mut b).is_err()).count();
    assert_eq!(updated, 1);

    // Updates aren't applied to a series without samples on the time range.
    assert!(collect(search(10_011, 20_000, "rev").unwrap()).is_empty());
    // Without the label, or with another one, the updates are usual series.
    for label in ["", "nosuch"] {
        assert_eq!(search(0, 20_000, label).unwrap().found.len(), 7);
    }
    let err = search(0, 20_000, "__name__").err().unwrap();
    // Any of the series may come first.
    assert!(format!("{err:#}").contains(r#"from "__name__" label value of series m{id=""#), "{err:#}");
}

#[test]
fn processes_all_series_once() {
    let s = TestStorage::new();
    s.add(0..3000, [START, START + 1000].into_iter());
    let rss = s.search(START, START + 1000);
    assert!(rss.threads_count(max_workers()) > 1 || max_workers() == 1);
    // A worker processes one series at a time.
    let running: Vec<AtomicUsize> = (0..max_workers()).map(|_| AtomicUsize::new(0)).collect();
    let calls = AtomicUsize::new(0);
    let f = |rs: &mut Series, worker_id: usize| {
        assert_eq!(running[worker_id].fetch_add(1, Ordering::SeqCst), 0);
        calls.fetch_add(1, Ordering::Relaxed);
        // The callback may modify the series.
        rs.values.clear();
        rs.metric_name.tags.clear();
        running[worker_id].fetch_sub(1, Ordering::SeqCst);
        Ok(())
    };
    Box::new(rss).run_parallel(&Tracer::default(), &f).unwrap();
    assert_eq!(calls.into_inner(), 3000);
    assert_eq!(collect(s.search(START, START)).len(), 3000);
}

#[test]
fn small_results_keep_the_order_of_workers() {
    let s = TestStorage::new();
    s.add(0..50, [START].into_iter());
    let rss = s.search(START, START);
    assert_eq!(rss.threads_count(max_workers()), 1);
    let calls = Mutex::new(Vec::new());
    let f = |_: &mut Series, worker_id: usize| {
        calls.lock().push(worker_id);
        Ok(())
    };
    Box::new(rss).run_parallel(&Tracer::default(), &f).unwrap();
    let workers = max_workers().min(50);
    // The queue of the last worker goes first, as in Go. The series stay with their workers.
    let order = std::iter::once(workers - 1).chain(0..workers - 1);
    let want: Vec<usize> = order.flat_map(|id| (id..50).step_by(workers).map(move |_| id)).collect();
    assert_eq!(calls.into_inner(), want);
}

#[test]
fn stops_at_the_first_error() {
    let s = TestStorage::new();
    s.add(0..1000, (0..100).map(|i| START + i * 1000));
    let calls = AtomicUsize::new(0);
    let f = |_: &mut Series, _: usize| {
        calls.fetch_add(1, Ordering::Relaxed);
        Err(anyhow!("foo"))
    };
    let err = Box::new(s.search(START, START + 100_000)).run_parallel(&Tracer::default(), &f).unwrap_err();
    assert_eq!(err.to_string(), "foo");
    assert!(calls.into_inner() <= max_workers());
}

#[test]
fn canceled_queries_fail() {
    let s = TestStorage::new();
    s.add(0..1000, (0..100).map(|i| START + i * 1000));
    let qt = Tracer::default();
    let sq = query(START, START + 100_000);

    // Cancel in the middle of the processing.
    let deadline = Deadline::default();
    let rss = s.ns.process_search_query(&qt, &sq, &deadline).unwrap();
    let f = |_: &mut Series, _: usize| {
        deadline.cancel();
        Ok(())
    };
    let err = Box::new(rss).run_parallel(&qt, &f).unwrap_err();
    assert!(err.downcast_ref::<CanceledError>().is_some(), "{err:#}");

    let err = s.ns.process_search_query(&qt, &sq, &deadline).err().unwrap();
    assert_eq!(format!("{err:#}"), "context error before starting the query processing: context canceled");
    assert!(err.downcast_ref::<CanceledError>().is_some());

    let deadline = Deadline::default();
    let export = |_: &[u8], _: &mut _, _: usize| {
        deadline.cancel();
        Ok(())
    };
    let err = s.ns.export_blocks(&qt, &sq, &deadline, &export).unwrap_err();
    assert_eq!(format!("{err:#}"), "context error during the query: context canceled");

    for err in [
        s.ns.label_names(&qt, &sq, 0, &deadline).unwrap_err(),
        s.ns.label_values(&qt, "id", &sq, 0, &deadline).unwrap_err(),
        s.ns.search_metric_names(&qt, &sq, &deadline).unwrap_err(),
        s.ns.series_count(&qt, &deadline).unwrap_err(),
        s.ns.tsdb_status(&qt, &sq, "", 10, &deadline).unwrap_err(),
    ] {
        assert!(err.downcast_ref::<CanceledError>().is_some(), "{err:#}");
    }
}

#[test]
fn exports_blocks() {
    let s = TestStorage::new();
    s.add(0..100, (0..10_000).map(|i| START + i * 1000));
    let qt = Tracer::default();
    let sq = query(START, START + 5_000_000);
    let samples = AtomicUsize::new(0);
    let export = |name: &[u8], block: &mut esm_storage::storage::block::Block, worker_id: usize| {
        assert!(worker_id < NetStorage::max_export_workers());
        let mut mn = Default::default();
        unmarshal_metric_name(&mut mn, name)?;
        assert!(id(&mn) < 100);
        block.unmarshal_data()?;
        let (mut timestamps, mut values) = (Vec::new(), Vec::new());
        block.append_rows_with_time_range_filter(&mut timestamps, &mut values, sq.time_range());
        assert!(timestamps.iter().zip(&values).all(|(&ts, &v)| v == value(id(&mn), ts)));
        samples.fetch_add(timestamps.len(), Ordering::Relaxed);
        Ok(())
    };
    s.ns.export_blocks(&qt, &sq, &Deadline::default(), &export).unwrap();
    assert_eq!(samples.into_inner(), 100 * 5001);

    let fail = |_: &[u8], _: &mut _, _: usize| Err(anyhow!("foo"));
    let err = format!("{:#}", s.ns.export_blocks(&qt, &sq, &Deadline::default(), &fail).unwrap_err());
    assert!(err.starts_with("search error after reading ") && err.ends_with(" data blocks: foo"), "{err}");
}

#[test]
fn metadata() {
    let s = TestStorage::new();
    s.add(0..3, [START].into_iter());
    let (qt, deadline) = (Tracer::default(), Deadline::default());
    let sq = query(START, START);
    assert_eq!(s.ns.label_names(&qt, &sq, 0, &deadline).unwrap(), [b"__name__".to_vec(), b"id".to_vec()]);
    let values = s.ns.label_values(&qt, "id", &sq, 0, &deadline).unwrap();
    assert_eq!(values, [b"00000".to_vec(), b"00001".to_vec(), b"00002".to_vec()]);
    assert_eq!(s.ns.series_count(&qt, &deadline).unwrap(), 3);
    assert_eq!(s.ns.search_metric_names(&qt, &sq, &deadline).unwrap().len(), 3);
    assert_eq!(s.ns.tsdb_status(&qt, &sq, "id", 10, &deadline).unwrap().total_series, 3);
    assert!(s.ns.metrics_metadata(&qt, 0, "", &deadline).unwrap().is_empty());

    let mut metric_name_raw = Vec::new();
    marshal_metric_name_raw(&mut metric_name_raw, Tenant {}, [(&b"__name__"[..], &b"other"[..])]);
    s.vms.register_metric_names(&qt, &[MetricRow { metric_name_raw, timestamp: START, value: 0.0 }]);
    s.vms.debug_flush();
    assert_eq!(s.ns.series_count(&qt, &deadline).unwrap(), 4);
    assert_eq!(s.ns.delete_series(&qt, &sq, &deadline).unwrap(), 3);
    assert!(collect(s.search(START, START)).is_empty());
}

/// Go reports the errors of the series search through `Search.Error`, before the first block.
#[test]
fn series_search_errors_name_the_blocks_read() {
    let s = TestStorage::new();
    s.add(0..3, [START].into_iter());
    let (qt, deadline) = (Tracer::default(), Deadline::default());
    let mut sq = query(START, START);
    sq.max_metrics = 1;
    let want = "search error after reading 0 data blocks: ";
    let export = |_: &[u8], _: &mut _, _: usize| Ok(());
    for err in [
        s.ns.process_search_query(&qt, &sq, &deadline).map(|_| ()).unwrap_err(),
        s.ns.export_blocks(&qt, &sq, &deadline, &export).unwrap_err(),
    ] {
        let err = format!("{err:#}");
        assert!(err.starts_with(want) && err.contains("the number of matching timeseries exceeds 1"), "{err}");
    }
}
