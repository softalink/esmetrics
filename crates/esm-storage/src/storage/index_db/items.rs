//! Registration of new series in the index.
use std::cell::RefCell;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use esm_runtime::{clock, panicf};
use esm_util::atomicutil::CachePadded;
use xxhash_rust::xxh64::xxh64;

use super::IndexDb;
use crate::storage::index_key::{
    GRAPHITE_REVERSE_TAG_KEY, KV_SEPARATOR_CHAR, NS_PREFIX_DATE_METRIC_ID_TO_METRIC_NAME,
    NS_PREFIX_DATE_METRIC_ID_TO_TSID, NS_PREFIX_DATE_METRIC_NAME_TO_TSID, NS_PREFIX_DATE_TAG_TO_METRIC_IDS,
    NS_PREFIX_DATE_TO_METRIC_ID, NS_PREFIX_METRIC_ID_TO_METRIC_NAME, NS_PREFIX_METRIC_ID_TO_TSID,
    NS_PREFIX_METRIC_NAME_TO_TSID, NS_PREFIX_TAG_TO_METRIC_IDS, TAG_SEPARATOR_CHAR, marshal_composite_tag_key,
    marshal_tag_value, marshal_tag_value_no_trailing_tag_separator, reverse_bytes, unmarshal_tag_value,
};
use crate::storage::metric_name::{MarshaledMetricName, MetricName};
use crate::storage::quote::quote_bytes;
use crate::storage::tsid::Tsid;
use crate::tenant::Tenant;

/// Fills `Tsid` for a new series. The tags of `mn` must be sorted.
pub fn generate_tsid(mn: &MetricName) -> Tsid {
    // Assume that the job-like metric is put at mn.tags[0], while instance-like metric is put at mn.tags[1].
    // This allows grouping data blocks for the same (job, instance) close to each other on disk.
    // This reduces disk seeks and disk read IO when data blocks are read from disk for the same job and/or instance.
    // For example, data blocks for time series matching `process_resident_memory_bytes{job="vmstorage"}`
    // are physically adjacent on disk.
    let tag_hash = |i: usize| mn.tags.get(i).map_or(0, |tag| xxh64(&tag.value, 0) as u32);
    Tsid {
        tenant: mn.tenant,
        metric_group_id: xxh64(&mn.metric_group, 0),
        job_id: tag_hash(0),
        instance_id: tag_hash(1),
        metric_id: generate_unique_metric_id(),
    }
}

/// Returns local unique metric id.
///
/// The ids must be dense. If they are sparse, then this may hurt the performance of metric ids intersection.
fn generate_unique_metric_id() -> u64 {
    // This number mustn't go backwards on restarts, otherwise collisions are possible.
    // So don't change time on the server between restarts.
    static NEXT_UNIQUE_METRIC_ID: LazyLock<CachePadded<AtomicU64>> =
        LazyLock::new(|| CachePadded(AtomicU64::new(clock::now_nanos() as u64)));
    NEXT_UNIQUE_METRIC_ID.0.fetch_add(1, Ordering::Relaxed) + 1
}

/// Items to be added to the index, stored in a single buffer.
#[derive(Default)]
pub(super) struct IndexItems {
    pub(super) buf: Vec<u8>,
    /// The ends of the items in `buf`.
    ends: Vec<usize>,
}

impl IndexItems {
    /// Finishes the current item, which has been appended to `buf`.
    pub(super) fn next(&mut self) {
        self.ends.push(self.buf.len());
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.ends.iter().scan(0, |start, &end| {
            let item = &self.buf[*start..end];
            *start = end;
            Some(item)
        })
    }

    pub(super) fn reset(&mut self) {
        self.buf.clear();
        self.ends.clear();
    }

    /// Adds an item consisting of `parts`.
    fn push(&mut self, parts: &[&[u8]]) {
        parts.iter().for_each(|part| self.buf.extend_from_slice(part));
        self.next();
    }

    /// Adds tag -> metric id items for all the tags of `mn`. Every item starts with `prefix`.
    ///
    /// Rows contain escaped strings, so most of them are copied from the marshaled name.
    fn register_tag_indexes(&mut self, prefix: &[u8], mn: &MarshaledMetricName<'_>, metric_id: u64) {
        let metric_id = metric_id.to_be_bytes();

        // Add metric group -> metric id entry.
        self.push(&[prefix, &[TAG_SEPARATOR_CHAR], mn.group, &metric_id]);

        let mut group = Vec::with_capacity(mn.group.len());
        if let Err(e) = unmarshal_tag_value(&mut group, mn.group) {
            panicf!("BUG: cannot unmarshal metric group {}: {e:#}", quote_bytes(mn.group));
        }
        if group.contains(&b'.') {
            // This is most likely a Graphite metric like 'foo.bar.baz'.
            // Store reverse metric name 'zab.rab.oof' in order to speed up search for '*.bar.baz'
            // when the Graphite wildcard has a suffix matching small number of time series.
            self.buf.extend_from_slice(prefix);
            marshal_tag_value(&mut self.buf, GRAPHITE_REVERSE_TAG_KEY);
            let mut reversed_group = Vec::with_capacity(group.len());
            reverse_bytes(&mut reversed_group, &group);
            marshal_tag_value(&mut self.buf, &reversed_group);
            self.push(&[&metric_id]);
        }

        // Add tag -> metric id entries.
        for tag in mn.tags() {
            self.push(&[prefix, tag.raw, &metric_id]);
        }

        // Add index entries for composite tags: metric group + tag -> metric id.
        let mut composite_key = Vec::with_capacity(group.len() + 6);
        marshal_composite_tag_key(&mut composite_key, &group, &[]);
        let mut composite_prefix = Vec::with_capacity(composite_key.len());
        marshal_tag_value_no_trailing_tag_separator(&mut composite_prefix, &composite_key);
        for tag in mn.tags() {
            self.push(&[prefix, &composite_prefix, tag.raw, &metric_id]);
        }
    }
}

thread_local! {
    static INDEX_ITEMS: RefCell<IndexItems> = RefCell::default();
}

impl IndexDb {
    /// Registers a new series in both global and per-day indexes, depending on which of them are enabled.
    ///
    /// `metric_name` is the output of [`MetricName::marshal`] for the name with sorted tags.
    pub fn create_all_indexes(&self, date: u64, tsid: &Tsid, metric_name: &[u8]) {
        self.create_global_indexes(tsid, metric_name);
        self.create_per_day_indexes(date, tsid, metric_name);
    }

    /// Registers the series in the global index, if the per-day index is disabled.
    pub fn create_global_indexes(&self, tsid: &Tsid, metric_name: &[u8]) {
        self.check_registration_enabled();
        if !self.env.disable_per_day_index {
            return;
        }
        self.add_items(|items| {
            let mn = parse_metric_name(metric_name);
            let metric_id = &tsid.metric_id.to_be_bytes();
            let tsid_bytes = &tsid.to_bytes();
            let tenant = &tsid.tenant.to_be_bytes();
            items.push(&[&[NS_PREFIX_METRIC_NAME_TO_TSID], metric_name, &[KV_SEPARATOR_CHAR], tsid_bytes]);
            items.push(&[&[NS_PREFIX_METRIC_ID_TO_METRIC_NAME], tenant, metric_id, metric_name]);
            items.push(&[&[NS_PREFIX_METRIC_ID_TO_TSID], tenant, metric_id, tsid_bytes]);
            let mut prefix = [NS_PREFIX_TAG_TO_METRIC_IDS; Tenant::SIZE + 1];
            prefix[1..].copy_from_slice(tenant);
            items.register_tag_indexes(&prefix, &mn, tsid.metric_id);
        });
        // Other threads add rows without waiting for the entries once the id is in the cache.
        self.metric_id_cache.set(tsid.metric_id);
    }

    /// Registers the series in the index for the given `date`, if the per-day index isn't disabled.
    pub fn create_per_day_indexes(&self, date: u64, tsid: &Tsid, metric_name: &[u8]) {
        self.check_registration_enabled();
        if self.env.disable_per_day_index {
            return;
        }
        self.add_items(|items| {
            let mn = parse_metric_name(metric_name);
            let date = &date.to_be_bytes();
            let metric_id = &tsid.metric_id.to_be_bytes();
            let tsid_bytes = &tsid.to_bytes();
            let tenant = &tsid.tenant.to_be_bytes();
            items.push(&[&[NS_PREFIX_DATE_TO_METRIC_ID], tenant, date, metric_id]);
            items.push(&[&[NS_PREFIX_DATE_METRIC_NAME_TO_TSID], date, metric_name, &[KV_SEPARATOR_CHAR], tsid_bytes]);
            let mut prefix = [NS_PREFIX_DATE_TAG_TO_METRIC_IDS; Tenant::SIZE + 9];
            prefix[1..][..Tenant::SIZE].copy_from_slice(tenant);
            prefix[1 + Tenant::SIZE..].copy_from_slice(date);
            items.register_tag_indexes(&prefix, &mn, tsid.metric_id);
            items.push(&[&[NS_PREFIX_DATE_METRIC_ID_TO_METRIC_NAME], tenant, date, metric_id, metric_name]);
            items.push(&[&[NS_PREFIX_DATE_METRIC_ID_TO_TSID], tenant, date, metric_id, tsid_bytes]);
        });
        // Other threads add rows without waiting for the entries once the id is in the cache.
        self.date_metric_id_cache.set(date, tsid.metric_id);
    }

    fn check_registration_enabled(&self) {
        if self.no_register_new_series {
            panicf!("BUG: registration of new series is disabled for indexDB {:?}", self.name);
        }
    }

    /// Adds the items created by `fill` to the index.
    pub(super) fn add_items(&self, fill: impl FnOnce(&mut IndexItems)) {
        INDEX_ITEMS.with_borrow_mut(|items| {
            items.reset();
            fill(items);
            self.tb.add_items(items.iter());
        });
    }
}

fn parse_metric_name(metric_name: &[u8]) -> MarshaledMetricName<'_> {
    MarshaledMetricName::new(metric_name)
        .unwrap_or_else(|e| panicf!("BUG: cannot parse metricName {}: {e:#}", quote_bytes(metric_name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_items() {
        // The buffer, the items and the start of the next item.
        let check = |got: &IndexItems, buf: &[u8], items: &[&[u8]], start: usize| {
            assert_eq!(got.buf, buf);
            assert_eq!(got.iter().collect::<Vec<_>>(), items);
            assert_eq!(got.ends.last().copied().unwrap_or(0), start);
        };
        let a: &[u8] = &[1];
        let b: &[u8] = &[2, 2];
        let c: &[u8] = &[3, 3, 3];
        let d: &[u8] = &[4, 4, 4, 4];

        let mut got = IndexItems::default();
        got.buf.extend_from_slice(a);
        got.next();
        check(&got, a, &[a], a.len());

        got.buf.extend_from_slice(b);
        got.next();
        check(&got, &[a, b].concat(), &[a, b], a.len() + b.len());

        got.buf.extend_from_slice(c);
        got.next();
        check(&got, &[a, b, c].concat(), &[a, b, c], a.len() + b.len() + c.len());

        got.buf.extend_from_slice(d);
        got.next();
        check(&got, &[a, b, c, d].concat(), &[a, b, c, d], a.len() + b.len() + c.len() + d.len());

        got.reset();
        check(&got, &[], &[], 0);
    }
}
