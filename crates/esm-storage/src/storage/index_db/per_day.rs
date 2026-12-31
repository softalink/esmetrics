//! Concurrent searches in the per-day index.
use std::fmt::{Display, Formatter};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, bounded};
use esm_runtime::cgroup;
use esm_runtime::querytracer::Tracer;
use parking_lot::Mutex;

use super::filters::{Filters, Span};
use crate::parallel;
use crate::storage::partition::CancelCheck;
use crate::storage::quote::quote_bytes;
use crate::storage::tag_filters::TagFilters;
use crate::storage::time::{GLOBAL_INDEX_DATE, GLOBAL_INDEX_TIME_RANGE, TimeRange, date_to_string};

/// Limits the number of concurrent searches in per-day index over all the indexes. This should reduce
/// cpu and memory utilization for queries with long time ranges.
///
/// The channel contains an item per running search.
static CONCURRENCY_LIMIT: LazyLock<(Sender<()>, Receiver<()>)> =
    LazyLock::new(|| bounded(2 * cgroup::available_cpus()));

struct Permit;

impl Permit {
    /// Waits until the search may be started. Returns `None` if it is canceled.
    fn acquire(ctx: CancelCheck<'_>) -> Option<Self> {
        const CANCEL_CHECK_INTERVAL: Duration = Duration::from_millis(20);
        while CONCURRENCY_LIMIT.0.send_timeout((), CANCEL_CHECK_INTERVAL).is_err() {
            ctx().ok()?;
        }
        Some(Self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        // It never fails, since the channel contains the item of this permit.
        let _ = CONCURRENCY_LIMIT.1.try_recv();
    }
}

/// Calls `search` for every date in the inclusive range `(min_date, max_date)` in parallel,
/// and returns the results in the order of dates.
///
/// `search` mustn't call this function.
pub(super) fn search_per_day<R: Send>(
    ctx: CancelCheck<'_>,
    (min_date, max_date): (u64, u64),
    search: impl Fn(u64) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    let days = (max_date - min_date + 1) as usize;
    let results = Mutex::new((0..days).map(|_| None).collect::<Vec<_>>());
    let next_day = AtomicU64::new(0);
    parallel::run(days.min(cgroup::available_cpus()) - 1, || {
        loop {
            let day = next_day.fetch_add(1, Ordering::Relaxed);
            if day >= days as u64 {
                return;
            }
            let Some(permit) = Permit::acquire(ctx) else { return };
            let result = search(min_date + day);
            drop(permit);
            if result.is_err() {
                // There is no sense in searching for the remaining dates.
                next_day.store(days as u64, Ordering::Relaxed);
            }
            results.lock()[day as usize] = Some(result);
        }
    });
    ctx()?;
    // Dates are skipped only after an error, but it may be stored after the skipped date.
    let mut found = Vec::with_capacity(days);
    for result in results.into_inner().into_iter().flatten() {
        found.push(result?);
    }
    Ok(found)
}

/// A search over a time range, which is performed separately for every date.
pub(super) struct RangeSearch<'a> {
    pub(super) ctx: CancelCheck<'a>,
    /// What is searched for, the filters and the limits are needed for tracing.
    pub(super) what: &'a str,
    pub(super) label_name: Option<&'a [u8]>,
    pub(super) tfss: &'a [Arc<TagFilters>],
    pub(super) limits: &'a [(&'a str, usize)],
}

impl RangeSearch<'_> {
    /// Calls `search` for every date in `tr`, or for the global index if `tr` is [`GLOBAL_INDEX_TIME_RANGE`].
    /// The results for multiple dates are combined by `merge`.
    pub(super) fn run<R: Send>(
        &self,
        qt: &Tracer,
        tr: TimeRange,
        search: impl Fn(&Tracer, u64) -> Result<R> + Sync,
        merge: impl FnOnce(&Tracer, Vec<R>) -> Result<R>,
    ) -> Result<R> {
        let what = self.what;
        if tr == GLOBAL_INDEX_TIME_RANGE {
            let args = Args { search: self, date: None, tr: None };
            let qt = Span::new(qt, format_args!("search {what} in global index: {args}"));
            return search(&qt, GLOBAL_INDEX_DATE);
        }
        let search = |qt: &Tracer, date| {
            let args = Args { search: self, date: Some(date), tr: None };
            let qt = Span::new(qt, format_args!("search {what} in per-day index on 1 day: {args}"));
            search(&qt, date)
        };
        let (min_date, max_date) = tr.date_range();
        if min_date == max_date {
            return search(qt, min_date);
        }
        let days = max_date - min_date + 1;
        let args = Args { search: self, date: None, tr: Some(tr) };
        let qt = Span::new(qt, format_args!("parallel search {what} in per-day index on {days} days: {args}"));
        let results = search_per_day(self.ctx, (min_date, max_date), |date| search(&qt, date))?;
        merge(&qt, results)
    }
}

/// Displays the arguments of a search.
struct Args<'a> {
    search: &'a RangeSearch<'a>,
    date: Option<u64>,
    tr: Option<TimeRange>,
}

impl Display for Args<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if let Some(label_name) = self.search.label_name {
            write!(f, "labelName={}, ", quote_bytes(label_name))?;
        }
        write!(f, "filters={}", Filters(self.search.tfss))?;
        if let Some(date) = self.date {
            write!(f, ", date={}", date_to_string(date))?;
        }
        if let Some(tr) = self.tr {
            write!(f, ", timeRange={tr}")?;
        }
        self.search.limits.iter().try_for_each(|(name, limit)| write!(f, ", {name}={limit}"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;

    use anyhow::{bail, ensure};

    use super::*;

    #[test]
    fn results_are_ordered_and_errors_are_returned() {
        let dates = search_per_day(&|| Ok(()), (10, 109), Ok).unwrap();
        assert_eq!(dates, (10..=109).collect::<Vec<_>>());

        let err = search_per_day(&|| Ok(()), (1, 100), |date| {
            ensure!(date != 50, "cannot search");
            Ok(())
        });
        assert_eq!(err.unwrap_err().to_string(), "cannot search");
    }

    /// Starting a thread is more expensive than a small search.
    #[test]
    fn threads_are_reused() {
        let ids = Mutex::new(HashSet::new());
        for _ in 0..300 {
            search_per_day(&|| Ok(()), (1, 20), |_| {
                ids.lock().insert(std::thread::current().id());
                std::thread::sleep(Duration::from_micros(100));
                Ok(())
            })
            .unwrap();
        }
        let threads_count = ids.into_inner().len();
        assert!(threads_count <= 4 * cgroup::available_cpus() + 1, "{threads_count}");
    }

    #[test]
    fn canceled_search_returns_error() {
        let is_canceled = AtomicBool::new(false);
        let ctx = || if is_canceled.load(Ordering::Relaxed) { bail!("context canceled") } else { Ok(()) };
        let err = search_per_day(&ctx, (1, 1000), |_| {
            is_canceled.store(true, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(err.unwrap_err().to_string(), "context canceled");
    }
}
