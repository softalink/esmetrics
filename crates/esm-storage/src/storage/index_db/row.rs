//! Parsing of tag->metricIDs rows and merging of adjacent rows for the same tag.
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, ensure};
use esm_mergeset::Item;
use esm_runtime::panicf;
use esm_util::uint64set::Set;

use crate::storage::index_key::{NS_PREFIX_DATE_TAG_TO_METRIC_IDS, NS_PREFIX_TAG_TO_METRIC_IDS};
use crate::storage::metric_name::marshaled::{MarshaledTag, split_tag};
use crate::storage::quote::quote_bytes;
use crate::tenant::Tenant;

/// Limits the number of metric ids in a tag->metricIDs row.
///
/// This reduces overhead on index and metaindex in mergeset.
pub(crate) const MAX_METRIC_IDS_PER_ROW: usize = 64;

/// The number of index blocks where tag->metricIDs rows couldn't be merged because of duplicate metric ids.
pub static INDEX_BLOCKS_WITH_METRIC_IDS_INCORRECT_ORDER: AtomicU64 = AtomicU64::new(0);
/// The number of index blocks with merged tag->metricIDs rows.
pub static INDEX_BLOCKS_WITH_METRIC_IDS_PROCESSED: AtomicU64 = AtomicU64::new(0);

/// Marshaled metric ids from the end of a row.
#[derive(Clone, Copy)]
pub(super) struct MetricIds<'a>(&'a [[u8; 8]]);

impl<'a> MetricIds<'a> {
    /// `tail` is the end of `row`.
    #[inline]
    pub(super) fn new(row: &[u8], tail: &'a [u8]) -> Result<Self> {
        let (ids, remainder) = tail.as_chunks();
        ensure!(!tail.is_empty(), "missing metricID in the tag->metricIDs row {}", quote_bytes(row));
        ensure!(
            remainder.is_empty(),
            "invalid tail length in the tag->metricIDs row; got {} bytes; must be multiple of 8 bytes",
            tail.len()
        );
        Ok(Self(ids))
    }

    #[inline]
    pub(super) fn len(self) -> usize {
        self.0.len()
    }

    #[inline]
    pub(super) fn iter(self) -> impl Iterator<Item = u64> + use<'a> {
        self.0.iter().map(|id| u64::from_be_bytes(*id))
    }

    /// Returns the number of ids, which are in `filter` if it is given, and aren't in `negative_filter`.
    pub(super) fn count_matching(self, filter: Option<&Set>, negative_filter: &Set) -> usize {
        match filter {
            None if negative_filter.is_empty() => self.len(),
            None => self.iter().filter(|&id| !negative_filter.has(id)).count(),
            Some(filter) => self.iter().filter(|&id| filter.has(id) && !negative_filter.has(id)).count(),
        }
    }
}

/// A parsed tag->metricIDs or (date,tag)->metricIDs row.
pub(super) struct TagRow<'a> {
    /// The row without metric ids.
    prefix: &'a [u8],
    pub(super) tag: MarshaledTag<'a>,
    pub(super) metric_ids: MetricIds<'a>,
}

impl<'a> TagRow<'a> {
    /// Parses `row`, which must start with `ns_prefix`.
    pub(super) fn new(row: &'a [u8], ns_prefix: u8) -> Result<Self> {
        let (&got, tail) =
            row.split_first().with_context(|| format!("invalid tag->metricIDs row {}", quote_bytes(row)))?;
        ensure!(
            got == ns_prefix,
            "invalid prefix for tag->metricIDs row {}; got {got}; want {ns_prefix}",
            quote_bytes(row)
        );
        let tail = tail
            .get(Tenant::SIZE..)
            .with_context(|| format!("cannot unmarshal the tenant of tag->metricIDs row {}", quote_bytes(row)))?;
        let date_len = if ns_prefix == NS_PREFIX_DATE_TAG_TO_METRIC_IDS { size_of::<u64>() } else { 0 };
        let tail = tail.get(date_len..).with_context(|| {
            format!(
                "cannot unmarshal date from (date, tag)->metricIDs row {} from {} bytes; want at least 8 bytes",
                quote_bytes(row),
                tail.len()
            )
        })?;
        let (tag, tail) = split_tag(tail)
            .with_context(|| format!("cannot unmarshal tag from tag->metricIDs row {}", quote_bytes(row)))?;
        Ok(Self { prefix: &row[..row.len() - tail.len()], tag, metric_ids: MetricIds::new(row, tail)? })
    }
}

#[derive(Default)]
struct Scratch {
    data: Vec<u8>,
    items: Vec<Item>,
    pending_metric_ids: Vec<u64>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

/// Merges rows with common tags in a block of sorted `items`, which refer to `data`.
///
/// It is called by mergeset for every block. The results must be the same as in Go.
pub(crate) fn merge_tag_to_metric_ids_rows(data: &mut Vec<u8>, items: &mut Vec<Item>) {
    merge_rows(data, items, NS_PREFIX_TAG_TO_METRIC_IDS);
    merge_rows(data, items, NS_PREFIX_DATE_TAG_TO_METRIC_IDS);
}

fn merge_rows(data: &mut Vec<u8>, items: &mut Vec<Item>, ns_prefix: u8) {
    // Perform quick checks whether items contain rows starting from ns_prefix based on the fact that items are sorted.
    let [first, _, .., last] = &items[..] else {
        // The first and the last row must remain unchanged.
        return;
    };
    if first.bytes(data).first().is_some_and(|&ch| ch > ns_prefix)
        || last.bytes(data).first().is_some_and(|&ch| ch < ns_prefix)
    {
        return;
    }

    // items contain at least one row starting from ns_prefix. Merge rows with common tag.
    SCRATCH.with_borrow_mut(|src| {
        src.data.clear();
        src.data.extend_from_slice(data);
        src.items.clear();
        src.items.extend_from_slice(items);
        data.clear();
        items.clear();

        let mut dst = RowsWriter { data, items, pending: &mut src.pending_metric_ids, pending_prefix: &[] };
        let last_idx = src.items.len() - 1;
        for (i, item) in src.items.iter().enumerate() {
            let item = item.bytes(&src.data);
            if item.first() != Some(&ns_prefix) || i == 0 || i == last_idx {
                // Write rows not starting with ns_prefix as is. Additionally write the first and the last row as is
                // in order to preserve sort order for adjacent blocks.
                dst.write(item);
                continue;
            }
            let row = TagRow::new(item, ns_prefix).unwrap_or_else(|e| {
                panicf!("FATAL: cannot parse row starting with nsPrefix {ns_prefix} during merge: {e:#}")
            });
            if row.metric_ids.len() >= MAX_METRIC_IDS_PER_ROW {
                dst.write(item);
                continue;
            }
            if row.prefix != dst.pending_prefix {
                dst.flush_pending_metric_ids();
                dst.pending_prefix = row.prefix;
            }
            dst.pending.extend(row.metric_ids.iter());
            if dst.pending.len() >= MAX_METRIC_IDS_PER_ROW {
                dst.flush_pending_metric_ids();
            }
        }
        if !dst.pending.is_empty() {
            panicf!("BUG: pending metricIDs must be empty at this point; got {} items", dst.pending.len());
        }

        if !are_items_sorted(data, items) {
            // Items could become unsorted if initial items contain duplicate metricIDs:
            //
            //   item1: 1, 1, 5
            //   item2: 1, 4
            //
            // Items could become the following after the merge:
            //
            //   item1: 1, 5
            //   item2: 1, 4
            //
            // i.e. item1 > item2
            //
            // Leave the original items unmerged, so they can be merged next time.
            // This case should be quite rare - if multiple data points are simultaneously inserted
            // into the same new time series from multiple concurrent threads.
            INDEX_BLOCKS_WITH_METRIC_IDS_INCORRECT_ORDER.fetch_add(1, Ordering::Relaxed);
            data.clear();
            data.extend_from_slice(&src.data);
            items.clear();
            items.extend_from_slice(&src.items);
            if !are_items_sorted(data, items) {
                panicf!("BUG: the original items weren't sorted; items={items:?}");
            }
        }
    });
    INDEX_BLOCKS_WITH_METRIC_IDS_PROCESSED.fetch_add(1, Ordering::Relaxed);
}

/// Writes rows to a block.
struct RowsWriter<'a> {
    data: &'a mut Vec<u8>,
    items: &'a mut Vec<Item>,
    /// Metric ids for the row, which isn't written yet.
    pending: &'a mut Vec<u64>,
    pending_prefix: &'a [u8],
}

impl RowsWriter<'_> {
    /// Writes `item` as is after pending metric ids.
    fn write(&mut self, item: &[u8]) {
        self.flush_pending_metric_ids();
        let start = self.data.len();
        self.data.extend_from_slice(item);
        self.push_item(start);
    }

    fn flush_pending_metric_ids(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.pending.sort_unstable();
        self.pending.dedup();
        let start = self.data.len();
        self.data.extend_from_slice(self.pending_prefix);
        for id in &*self.pending {
            self.data.extend_from_slice(&id.to_be_bytes());
        }
        self.push_item(start);
        self.pending.clear();
    }

    fn push_item(&mut self, start: usize) {
        self.items.push(Item { start: start as u32, end: self.data.len() as u32 });
    }
}

fn are_items_sorted(data: &[u8], items: &[Item]) -> bool {
    items.is_sorted_by(|a, b| a.bytes(data) <= b.bytes(data))
}

#[cfg(test)]
mod tests;
