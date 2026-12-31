//! A query whose client went away must stop, as Go's does through the request context.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use esm_promql::product::{PartialResponse, QueryTenants};
use esm_promql::promql::{CanceledError, EvalConfig, QueryStorage, SearchQuery, Series, SeriesFn, SeriesSet, exec};
use esm_promql::searchutil::Deadline;
use esm_runtime::querytracer::Tracer;

/// Hands every searched deadline to `on_search`, like a connection watcher would get it.
struct Storage {
    searches: AtomicUsize,
    on_search: Box<dyn Fn(&Deadline) + Send + Sync>,
}

struct OneSeries;

impl SeriesSet for OneSeries {
    fn len(&self) -> usize {
        1
    }

    fn run_parallel(self: Box<Self>, _: &Tracer, f: &SeriesFn) -> Result<()> {
        let mut series = Series::default();
        series.metric_name.metric_group = b"c".to_vec();
        series.timestamps = vec![1_000_000];
        series.values = vec![1.0];
        f(&mut series, 0)
    }
}

impl QueryStorage for Storage {
    fn search(
        &self,
        _: &Tracer,
        _: &SearchQuery,
        deadline: &Deadline,
        _: &PartialResponse,
    ) -> Result<Box<dyn SeriesSet>> {
        self.searches.fetch_add(1, Ordering::Relaxed);
        (self.on_search)(deadline);
        Ok(Box::new(OneSeries))
    }

    fn max_workers(&self) -> usize {
        1
    }
}

/// Returns the error of the query and the number of searches.
fn run(q: &str, on_search: impl Fn(&Deadline) + Send + Sync + 'static) -> (Option<String>, usize) {
    let storage = Arc::new(Storage { searches: AtomicUsize::new(0), on_search: Box::new(on_search) });
    let ec = EvalConfig {
        start: 1_000_000,
        end: 1_000_000,
        step: 60_000,
        max_points_per_series: 10_000,
        max_series: 1000,
        round_digits: 100,
        storage: Some(storage.clone()),
        ..EvalConfig::new(QueryTenants::for_tests())
    };
    let rv = exec(&Tracer::new(false, format_args!("test")), &ec, q, false);
    let err = rv.err().map(|err| {
        // The HTTP layer must be able to tell cancellations from the other errors.
        assert!(err.downcast_ref::<CanceledError>().is_some(), "{err:#}");
        format!("{err:#}")
    });
    (err, storage.searches.load(Ordering::Relaxed))
}

#[test]
fn canceled_query_stops() {
    for q in [
        "c",
        "sum(rate(c[5m]))",
        // The second side isn't evaluated once the first one has been canceled.
        "c + d",
        "max_over_time(rate(c[5m])[10m:1m])",
    ] {
        let (err, searches) = run(q, Deadline::cancel);
        let err = err.unwrap_or_else(|| panic!("{q}: the canceled query succeeded"));
        assert!(err.ends_with("context canceled"), "{q}: {err}");
        assert!(!err.contains("request timeout reached"), "{q}: {err}");
        assert_eq!(searches, 1, "{q}");
    }
    assert_eq!(run("c + d", |_| {}), (None, 2));
}

#[test]
fn query_is_canceled_from_another_thread() {
    let watched: Arc<Mutex<Option<std::sync::mpsc::Sender<Deadline>>>> = Arc::default();
    let (sender, receiver) = std::sync::mpsc::channel();
    *watched.lock().unwrap() = Some(sender);
    let watcher = std::thread::spawn(move || receiver.recv().map(|deadline: Deadline| deadline.cancel()));
    let (err, _) = run("c", move |deadline| {
        if let Some(sender) = watched.lock().unwrap().take() {
            sender.send(deadline.clone()).unwrap();
        }
        while !deadline.is_done() {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    assert!(err.is_some_and(|err| err.ends_with("context canceled")));
    watcher.join().unwrap().unwrap();
}

#[test]
fn first_context_error_wins() {
    let deadline = Deadline::default();
    let clone = deadline.clone();
    assert!(deadline.err().is_none() && !deadline.is_done());
    clone.cancel();
    assert!(deadline.is_done() && !deadline.exceeded());
    assert_eq!(deadline.err().unwrap().to_string(), "context canceled");

    // A request which has timed out stays timed out when its client goes away afterwards.
    let expired = Deadline::new(0, Duration::from_secs(1), "");
    expired.cancel();
    assert!(expired.err().unwrap().to_string().starts_with("request timeout reached: "));
}
