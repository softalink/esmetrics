//! `lib/storage/metricsmetadata`: an in-memory storage for metrics metadata.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::Sender;
use esm_runtime::errorf;
use esm_util::fasttime;
use esm_util::timeutil::add_jitter_to_duration;
use parking_lot::Mutex;
use xxhash_rust::xxh64::xxh64;

use crate::periodic::run_periodically;

mod row;

pub use row::{Row, unmarshal_rows};

/// The number of buckets in the storage.
#[doc(hidden)]
pub const BUCKETS_COUNT: usize = 8;

/// Items are deleted after this duration if they aren't written again.
pub const METADATA_EXPIRE_DURATION: Duration = Duration::from_secs(3600);

/// The approximate in-memory overhead per row in Go: the size of the row plus 24 bytes for the map.
/// It is kept, so the given size limit fits the same number of rows.
const PER_ITEM_OVERHEAD: usize = 104 + 24;

/// Storage for metrics metadata. Dropping it stops the background cleaner.
pub struct Storage {
    buckets: Arc<[Bucket; BUCKETS_COUNT]>,
    max_size_bytes: usize,
    cleaner: Option<(Sender<()>, JoinHandle<()>)>,
}

/// Metrics for the storage.
#[derive(Clone, Debug, Default)]
pub struct MetadataStorageMetrics {
    pub items_current: u64,
    pub current_size_bytes: u64,
    pub max_size_bytes: u64,
}

impl Storage {
    /// Creates a storage limited by `max_size_bytes`.
    pub fn new(max_size_bytes: usize) -> Self {
        let buckets = Arc::new(std::array::from_fn(|_| Bucket::new((max_size_bytes / BUCKETS_COUNT) as u64)));
        let (stop_tx, stop_rx) = crossbeam_channel::bounded(0);
        let cleaner = std::thread::spawn({
            let buckets = Arc::clone(&buckets);
            let period = add_jitter_to_duration(Duration::from_secs(60));
            move || run_periodically(&stop_rx, period, || clean_by_timeout(&buckets))
        });
        Self { buckets, max_size_bytes, cleaner: Some((stop_tx, cleaner)) }
    }

    /// Closes the storage and waits for all background tasks to finish. It is also done on drop.
    pub fn must_close(self) {}

    fn bucket(&self, metric_family_name: &[u8]) -> &Bucket {
        &self.buckets[(xxh64(metric_family_name, 0) % BUCKETS_COUNT as u64) as usize]
    }

    /// Adds `rows` to the storage. Empty fields don't override the existing ones.
    pub fn add(&self, rows: &[Row]) {
        let now = fasttime::unix_timestamp();
        for row in rows {
            self.bucket(&row.metric_family_name).add(row, now);
        }
    }

    /// Returns rows for the given tenant. Zero `limit` means no limit.
    ///
    /// Only the row for `metric_name` is returned if it isn't empty.
    pub fn get_for_tenant(&self, account_id: u32, project_id: u32, limit: usize, metric_name: &[u8]) -> Vec<Arc<Row>> {
        self.get_ext(Some((account_id, project_id)), limit, metric_name)
    }

    /// Returns rows for all the tenants. Zero `limit` means no limit.
    ///
    /// Only rows for `metric_name` are returned if it isn't empty.
    pub fn get(&self, limit: usize, metric_name: &[u8]) -> Vec<Arc<Row>> {
        self.get_ext(None, limit, metric_name)
    }

    fn get_ext(&self, tenant: Option<Tenant>, limit: usize, metric_name: &[u8]) -> Vec<Arc<Row>> {
        let mut items = Vec::new();
        if metric_name.is_empty() {
            for b in self.buckets.iter() {
                let inner = b.inner.lock();
                items.extend(
                    inner
                        .rows
                        .iter()
                        .filter(|(t, _)| tenant.is_none_or(|tenant| **t == tenant))
                        .flat_map(|(_, rows)| rows.values().map(|item| (item.last_write_time, Arc::clone(&item.row)))),
                );
            }
        } else {
            let inner = self.bucket(metric_name).inner.lock();
            items.extend(
                inner
                    .rows
                    .iter()
                    .filter(|(t, _)| tenant.is_none_or(|tenant| **t == tenant))
                    .filter_map(|(_, rows)| rows.get(metric_name))
                    .map(|item| (item.last_write_time, Arc::clone(&item.row))),
            );
        }
        items.sort_by(|(t1, a), (t2, b)| {
            let key = |row: &Row| (row.account_id, row.project_id);
            (t1, &a.metric_family_name, key(a)).cmp(&(t2, &b.metric_family_name, key(b)))
        });
        // The limit isn't applied to rows with the given name in Go.
        if limit > 0 && metric_name.is_empty() {
            items.drain(limit.min(items.len())..);
        }
        items.into_iter().map(|(_, row)| row).collect()
    }

    /// Updates `dst` with metrics of the storage.
    pub fn update_metrics(&self, dst: &mut MetadataStorageMetrics) {
        for b in self.buckets.iter() {
            dst.current_size_bytes += b.items_total_size.load(Relaxed);
            dst.items_current += b.items_current.load(Relaxed);
        }
        dst.max_size_bytes = self.max_size_bytes as u64;
    }

    /// Runs the background cleaner in tests with fake time.
    #[doc(hidden)]
    pub fn clean_by_timeout(&self) {
        clean_by_timeout(&self.buckets);
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        if let Some((stop, cleaner)) = self.cleaner.take() {
            drop(stop);
            if cleaner.join().is_err() {
                errorf!("BUG: the cleaner of metrics metadata panicked");
            }
        }
    }
}

fn clean_by_timeout(buckets: &[Bucket; BUCKETS_COUNT]) {
    let deadline = fasttime::unix_timestamp().saturating_sub(METADATA_EXPIRE_DURATION.as_secs());
    buckets.iter().for_each(|b| b.remove_written_before(deadline));
}

/// Account and project ids.
type Tenant = (u32, u32);

struct Bucket {
    max_size_bytes: u64,
    items_current: AtomicU64,
    items_total_size: AtomicU64,
    inner: Mutex<BucketInner>,
}

/// The tenant and the metric family name.
type RowKey = (Tenant, Arc<[u8]>);

#[derive(Default)]
struct BucketInner {
    rows: HashMap<Tenant, HashMap<Arc<[u8]>, Item>>,
    /// Items ordered by the last write time and the sequence number, for removing the oldest ones.
    by_write_time: BTreeMap<(u64, u64), RowKey>,
    next_seq: u64,
}

struct Item {
    /// The row is replaced on updates instead of being modified, since it may be referenced by readers.
    row: Arc<Row>,
    last_write_time: u64,
    seq: u64,
}

fn row_size(row: &Row) -> u64 {
    (PER_ITEM_OVERHEAD + row.metric_family_name.len() + row.help.len() + row.unit.len()) as u64
}

impl Bucket {
    fn new(max_size_bytes: u64) -> Self {
        Self {
            max_size_bytes,
            items_current: AtomicU64::new(0),
            items_total_size: AtomicU64::new(0),
            inner: Mutex::default(),
        }
    }

    fn add(&self, row: &Row, now: u64) {
        let mut guard = self.inner.lock();
        let inner = &mut *guard;
        let tenant = (row.account_id, row.project_id);
        let rows = inner.rows.entry(tenant).or_default();
        if let Some(item) = rows.get_mut(&row.metric_family_name[..]) {
            if !item.row.matches_non_empty_row(row) {
                let merged = item.row.merge(row);
                self.items_total_size.fetch_add(row_size(&merged), Relaxed);
                self.items_total_size.fetch_sub(row_size(&item.row), Relaxed);
                item.row = Arc::new(merged);
            }
            if item.last_write_time != now
                && let Some(key) = inner.by_write_time.remove(&(item.last_write_time, item.seq))
            {
                item.last_write_time = now;
                inner.by_write_time.insert((now, item.seq), key);
            }
            return;
        }

        let name: Arc<[u8]> = row.metric_family_name[..].into();
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.by_write_time.insert((now, seq), (tenant, Arc::clone(&name)));
        rows.insert(name, Item { row: Arc::new(row.clone()), last_write_time: now, seq });
        self.items_current.fetch_add(1, Relaxed);
        let size = self.items_total_size.fetch_add(row_size(row), Relaxed) + row_size(row);
        if size > self.max_size_bytes {
            self.remove_least_recently_written(inner);
        }
    }

    /// Deletes items written at `deadline` or before it.
    fn remove_written_before(&self, deadline: u64) {
        let mut inner = self.inner.lock();
        while inner.by_write_time.first_key_value().is_some_and(|((time, _), _)| *time <= deadline) {
            self.remove_least_recently_written(&mut inner);
        }
    }

    fn remove_least_recently_written(&self, inner: &mut BucketInner) {
        let Some((_, (tenant, name))) = inner.by_write_time.pop_first() else {
            return;
        };
        if let Some(item) = inner.rows.get_mut(&tenant).and_then(|rows| rows.remove(&name)) {
            self.items_current.fetch_sub(1, Relaxed);
            self.items_total_size.fetch_sub(row_size(&item.row), Relaxed);
        }
    }
}

#[cfg(test)]
mod tests;
