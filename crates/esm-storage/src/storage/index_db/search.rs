//! Point lookups in the index.
use std::ops::{Deref, DerefMut};

use anyhow::Result;
use esm_mergeset::TableSearch;
use esm_runtime::panicf;
use esm_util::pool::Pool;

use super::IndexDb;
use crate::storage::index_key::{
    KV_SEPARATOR_CHAR, NS_PREFIX_DATE_METRIC_ID_TO_METRIC_NAME, NS_PREFIX_DATE_METRIC_ID_TO_TSID,
    NS_PREFIX_DATE_METRIC_NAME_TO_TSID, NS_PREFIX_DATE_TAG_TO_METRIC_IDS, NS_PREFIX_DATE_TO_METRIC_ID,
    NS_PREFIX_METRIC_ID_TO_METRIC_NAME, NS_PREFIX_METRIC_ID_TO_TSID, NS_PREFIX_METRIC_NAME_TO_TSID,
    NS_PREFIX_TAG_TO_METRIC_IDS, marshal_common_prefix,
};
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::quote::quote_bytes;
use crate::storage::time::{GLOBAL_INDEX_DATE, date_to_string};
use crate::storage::tsid::Tsid;
use crate::tenant::Tenant;

/// Checks whether the search is canceled once per a number of iterations.
pub(super) struct PaceLimiter<'a> {
    ctx: CancelCheck<'a>,
    mask: u32,
    iterations: u32,
}

impl<'a> PaceLimiter<'a> {
    /// For cheap iterations.
    pub(super) fn fast(ctx: CancelCheck<'a>) -> Self {
        Self { ctx, mask: (1 << 16) - 1, iterations: 0 }
    }

    pub(super) fn medium(ctx: CancelCheck<'a>) -> Self {
        Self { ctx, mask: (1 << 14) - 1, iterations: 0 }
    }

    /// For expensive iterations.
    pub(super) fn slow(ctx: CancelCheck<'a>) -> Self {
        Self { ctx, mask: (1 << 12) - 1, iterations: 0 }
    }

    /// It must be called on every iteration.
    #[inline]
    pub(super) fn check(&mut self) -> Result<()> {
        let is_check_needed = self.iterations & self.mask == 0;
        self.iterations = self.iterations.wrapping_add(1);
        if is_check_needed { (self.ctx)() } else { Ok(()) }
    }
}

/// The reusable memory of a search.
#[derive(Default)]
pub(in crate::storage) struct Buffers {
    pub(super) ts: TableSearch,
    /// The key to search for.
    pub(super) kb: Vec<u8>,
    pub(super) metric_ids: Vec<u64>,
    /// A metric name or a cached value.
    pub(super) value: Vec<u8>,
}

/// It is small, since every item holds buffers for every part of the table.
static BUFFERS: Pool<Buffers> = Pool::new(16);

/// Buffers, which are returned to the pool on drop.
///
/// They don't borrow the index, so they can outlive an [`IndexSearch`], see [`IndexSearch::detach`].
pub(in crate::storage) struct PooledBuffers(Buffers);

impl Deref for PooledBuffers {
    type Target = Buffers;

    fn deref(&self) -> &Buffers {
        &self.0
    }
}

impl DerefMut for PooledBuffers {
    fn deref_mut(&mut self) -> &mut Buffers {
        &mut self.0
    }
}

impl Drop for PooledBuffers {
    fn drop(&mut self) {
        self.0.ts.must_close();
        BUFFERS.put(std::mem::take(&mut self.0));
    }
}

/// A search in the index. It sees the entries which were visible at the time of its creation.
///
/// It is cheaper to use a single search for many requests than to create a search per request.
/// It must be dropped before closing the index.
pub struct IndexSearch<'a> {
    pub(super) db: &'a IndexDb,
    pub(super) b: PooledBuffers,
    /// Only the entries of this tenant are searched.
    pub(super) tenant: Tenant,
}

impl IndexDb {
    /// Returns a search among the series of `tenant`.
    pub fn index_search(&self, tenant: Tenant) -> IndexSearch<'_> {
        self.index_search_with(tenant, false)
    }

    /// Set `sparse` for searches which read many blocks without reading them again soon.
    fn index_search_with(&self, tenant: Tenant, sparse: bool) -> IndexSearch<'_> {
        let mut b = PooledBuffers(BUFFERS.get_or(Buffers::default));
        b.ts.init(&self.tb, sparse);
        IndexSearch { db: self, b, tenant }
    }

    /// Continues the search suspended via [`IndexSearch::detach`], or starts a new one.
    pub(in crate::storage) fn resume_search(&self, tenant: Tenant, b: Option<PooledBuffers>) -> IndexSearch<'_> {
        match b {
            Some(b) => IndexSearch { db: self, b, tenant },
            None => self.index_search(tenant),
        }
    }

    /// Appends the marshaled metric name for the given `date` and series to `dst`. Returns false if it is missing.
    pub fn search_metric_name(
        &self,
        dst: &mut Vec<u8>,
        tenant: Tenant,
        date: u64,
        metric_id: u64,
        no_cache: bool,
    ) -> bool {
        self.index_search_with(tenant, no_cache).search_metric_name(dst, date, metric_id)
    }
}

/// Replaces the contents of `kb` with `parts`.
pub(super) fn set_key(kb: &mut Vec<u8>, parts: &[&[u8]]) {
    kb.clear();
    parts.iter().for_each(|part| kb.extend_from_slice(part));
}

/// Appends the common prefix of tag->metricIDs rows for the given date to `dst`.
pub(super) fn marshal_common_prefix_for_date(dst: &mut Vec<u8>, tenant: Tenant, date: u64) {
    marshal_common_prefix(dst, tag_ns_prefix(date), tenant);
    if date != GLOBAL_INDEX_DATE {
        dst.extend_from_slice(&date.to_be_bytes());
    }
}

/// Returns the first byte of tag->metricIDs rows for the given date.
pub(super) fn tag_ns_prefix(date: u64) -> u8 {
    if date == GLOBAL_INDEX_DATE { NS_PREFIX_TAG_TO_METRIC_IDS } else { NS_PREFIX_DATE_TAG_TO_METRIC_IDS }
}

impl IndexSearch<'_> {
    /// Suspends the search, so it can be stored next to the reference to the index.
    ///
    /// It must be resumed with the same index, and must be dropped before closing the index.
    pub(in crate::storage) fn detach(self) -> PooledBuffers {
        self.b
    }

    /// Returns the rest of the first item with the prefix from `self.b.kb`.
    fn first_item_tail(&mut self, what: &str) -> Option<&[u8]> {
        let Buffers { ts, kb, .. } = &mut *self.b;
        match ts.first_item_with_prefix(kb) {
            Ok(true) => Some(&ts.item()[kb.len()..]),
            Ok(false) => None,
            Err(e) => panicf!("FATAL: error when searching {what} by prefix {}: {e:#}", quote_bytes(kb)),
        }
    }

    /// Returns the id of the series with the given marshaled name, unless it is deleted.
    pub fn get_tsid_by_metric_name(&mut self, metric_name: &[u8], date: u64) -> Option<Tsid> {
        let dmis = self.db.deleted_metric_ids();
        let Buffers { ts, kb, .. } = &mut *self.b;
        if self.db.env.disable_per_day_index {
            set_key(kb, &[&[NS_PREFIX_METRIC_NAME_TO_TSID], metric_name, &[KV_SEPARATOR_CHAR]]);
        } else {
            let date = date.to_be_bytes();
            set_key(kb, &[&[NS_PREFIX_DATE_METRIC_NAME_TO_TSID], &date, metric_name, &[KV_SEPARATOR_CHAR]]);
        }
        ts.seek(kb);
        loop {
            match ts.next_item() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(e) => {
                    panicf!("FATAL: error when searching TSID by metricName; searchPrefix {}: {e:#}", quote_bytes(kb))
                }
            }
            let tsid = must_unmarshal_tsid(ts.item().strip_prefix(&kb[..])?, kb);
            if !dmis.has(tsid.metric_id) {
                return Some(tsid);
            }
            // The found id is deleted. Continue searching.
        }
    }

    /// Like [`Self::search_metric_name`], but consults the cache first.
    ///
    /// The caller must check whether the metric id is deleted.
    pub(super) fn search_metric_name_with_cache(&mut self, dst: &mut Vec<u8>, date: u64, metric_id: u64) -> bool {
        let env = &self.db.env;
        if env.get_metric_name_by_metric_id_from_cache(dst, metric_id) {
            return true;
        }
        let n = dst.len();
        if !self.search_metric_name(dst, date, metric_id) {
            return false;
        }
        env.put_metric_name_by_metric_id_to_cache(metric_id, &dst[n..]);
        true
    }

    /// Appends the marshaled metric name to `dst`. Returns false if it is missing.
    pub fn search_metric_name(&mut self, dst: &mut Vec<u8>, date: u64, metric_id: u64) -> bool {
        self.search_by_metric_id(
            NS_PREFIX_DATE_METRIC_ID_TO_METRIC_NAME,
            NS_PREFIX_METRIC_ID_TO_METRIC_NAME,
            date,
            metric_id,
            |_, name| dst.extend_from_slice(name),
        )
        .is_some()
    }

    /// Returns the series id. The caller must check whether the metric id is deleted.
    pub fn search_tsid(&mut self, date: u64, metric_id: u64) -> Option<Tsid> {
        self.search_by_metric_id(
            NS_PREFIX_DATE_METRIC_ID_TO_TSID,
            NS_PREFIX_METRIC_ID_TO_TSID,
            date,
            metric_id,
            |key, tsid| must_unmarshal_tsid(tsid, key),
        )
    }

    /// Calls `f` for the key and the value found for `metric_id`.
    fn search_by_metric_id<R>(
        &mut self,
        date_ns_prefix: u8,
        global_ns_prefix: u8,
        date: u64,
        metric_id: u64,
        f: impl FnOnce(&[u8], &[u8]) -> R,
    ) -> Option<R> {
        let metric_id = metric_id.to_be_bytes();
        let tenant = self.tenant.to_be_bytes();
        let mut is_found = false;
        if !self.db.env.disable_per_day_index {
            set_key(&mut self.b.kb, &[&[date_ns_prefix], &tenant, &date.to_be_bytes(), &metric_id]);
            is_found = self.first_item_tail("entry").is_some();
        }
        if !is_found {
            // Also search global index for backward compatibility.
            set_key(&mut self.b.kb, &[&[global_ns_prefix], &tenant, &metric_id]);
            self.first_item_tail("entry")?;
        }
        let Buffers { ts, kb, .. } = &*self.b;
        Some(f(kb, &ts.item()[kb.len()..]))
    }

    /// Returns true if there are entries of the tenant in the per-day index for `min_date` or later dates.
    pub(in crate::storage) fn has_dates_since(&mut self, min_date: u64) -> Result<bool> {
        let Buffers { ts, kb, .. } = &mut *self.b;
        set_key(kb, &[&[NS_PREFIX_DATE_TO_METRIC_ID], &self.tenant.to_be_bytes(), &min_date.to_be_bytes()]);
        ts.seek(kb);
        let prefix = &kb[..1 + Tenant::SIZE];
        Ok(ts.next_item()? && ts.item().starts_with(prefix))
    }

    /// Returns true if the series is registered in the per-day index for the given date.
    pub fn has_date_metric_id(&mut self, date: u64, metric_id: u64) -> bool {
        if self.db.date_metric_id_cache.has(date, metric_id) {
            return true;
        }
        let is_found = self.has_date_metric_id_slow(date, metric_id);
        if is_found {
            self.db.date_metric_id_cache.set(date, metric_id);
        }
        is_found
    }

    fn has_date_metric_id_slow(&mut self, date: u64, metric_id: u64) -> bool {
        set_key(
            &mut self.b.kb,
            &[
                &[NS_PREFIX_DATE_TO_METRIC_ID],
                &self.tenant.to_be_bytes(),
                &date.to_be_bytes(),
                &metric_id.to_be_bytes(),
            ],
        );
        let Some(tail) = self.first_item_tail("(date, metricID) entry") else { return false };
        if !tail.is_empty() {
            panicf!(
                "FATAL: unexpected entry for (date={}, metricID={metric_id}); got {}; want {}",
                date_to_string(date),
                quote_bytes(self.b.ts.item()),
                quote_bytes(&self.b.kb)
            );
        }
        true
    }

    /// Returns true if the series is registered in the index, which is enabled: either per-day or global.
    pub(in crate::storage) fn has_series(&mut self, date: u64, metric_id: u64) -> bool {
        if self.db.env.disable_per_day_index {
            self.has_metric_id(metric_id)
        } else {
            self.has_date_metric_id(date, metric_id)
        }
    }

    /// Returns true if the series is registered in the global index.
    pub fn has_metric_id(&mut self, metric_id: u64) -> bool {
        if self.db.metric_id_cache.has(metric_id) {
            return true;
        }
        set_key(
            &mut self.b.kb,
            &[&[NS_PREFIX_METRIC_ID_TO_TSID], &self.tenant.to_be_bytes(), &metric_id.to_be_bytes()],
        );
        let is_found = self.first_item_tail("metricID").is_some();
        if is_found {
            self.db.metric_id_cache.set(metric_id);
        }
        is_found
    }
}

fn must_unmarshal_tsid(src: &[u8], key: &[u8]) -> Tsid {
    match Tsid::unmarshal(src) {
        Ok((tsid, [])) => tsid,
        Ok((_, tail)) => panicf!(
            "FATAL: unexpected non-empty tail left after unmarshaling TSID for prefix {}: {tail:X?}",
            quote_bytes(key)
        ),
        Err(e) => {
            panicf!("FATAL: cannot unmarshal the found TSID={src:X?} for prefix {}: {e:#}", quote_bytes(key))
        }
    }
}
