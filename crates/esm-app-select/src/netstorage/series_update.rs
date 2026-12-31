//! Updates of series (`series_update.go`). With `merge_latest_label`, a series with this label updates the samples of the series with
//! the same other labels. The value of the label is the revision; updates are applied in the order of revisions.
use std::num::IntErrorKind;
use std::ops::Range;

use anyhow::{Context, Result, anyhow};
use esm_promql::promql::Series;
use esm_runtime::gofmt::Quoted;
use esm_storage::storage::metric_name::MetricName;
use esm_util::stringsutil::quote_bytes;
use xxhash_rust::xxh64::xxh64;

/// A segment with blocks of an update.
pub(super) struct Update {
    /// The hash of the name.
    pub(super) hash: u64,
    /// The position of the name of the updated series.
    pub(super) name: Range<usize>,
    pub(super) revision: i64,
    pub(super) segment: u32,
}

/// The updates found by a search (`seriesUpdateContext`).
pub(super) struct SeriesUpdates {
    label: String,
    metric_name: MetricName,
    /// The marshaled names of the updated series.
    pub(super) names: Vec<u8>,
    pub(super) updates: Vec<Update>,
}

impl SeriesUpdates {
    /// Returns `None` if `label` is empty, which means that no series is an update.
    pub(super) fn new(label: &str) -> Option<Self> {
        (!label.is_empty()).then(|| Self {
            label: label.to_owned(),
            metric_name: MetricName::default(),
            names: Vec::new(),
            updates: Vec::new(),
        })
    }

    /// Remembers the segment if the series with the marshaled `name` is an update, and returns whether it is one.
    pub(super) fn try_add(&mut self, name: &[u8], segment: usize) -> Result<bool> {
        let mn = &mut self.metric_name;
        mn.unmarshal(name)
            .with_context(|| format!("cannot unmarshal metricName {:?}", String::from_utf8_lossy(name)))?;
        let value = mn.get_tag_value(&self.label).unwrap_or_default();
        if value.is_empty() {
            return Ok(false);
        }
        let revision = parse_revision(value).with_context(|| {
            format!("cannot parse update revision from {} label value of series {mn}", Quoted(&self.label))
        })?;
        mn.remove_tag(&self.label);
        let start = self.names.len();
        mn.marshal(&mut self.names);
        let hash = xxh64(&self.names[start..], 0);
        self.updates.push(Update { hash, name: start..self.names.len(), revision, segment: segment as u32 });
        Ok(true)
    }

    /// Must be called before [`Self::find`]. The blocks of a revision stay in the order of loading.
    pub(super) fn sort(&mut self) {
        let names = &self.names;
        let key = |u: &Update| (u.hash, &names[u.name.clone()], u.revision, u.segment);
        self.updates.sort_unstable_by(|a, b| key(a).cmp(&key(b)));
    }

    /// Returns the updates of the series with the marshaled `name`, grouped by revision in ascending order.
    pub(super) fn find(&self, name: &[u8]) -> impl Iterator<Item = &[Update]> {
        let key = |u: &Update| (u.hash, &self.names[u.name.clone()]);
        let wanted = (xxh64(name, 0), name);
        let updates = &self.updates[self.updates.partition_point(|u| key(u) < wanted)..];
        updates[..updates.partition_point(|u| key(u) == wanted)].chunk_by(|a, b| a.revision == b.revision)
    }
}

/// `strconv.ParseInt(value, 10, 64)`
fn parse_revision(value: &[u8]) -> Result<i64> {
    let text = String::from_utf8_lossy(value);
    text.parse::<i64>().map_err(|_| {
        // Go parses the number without the sign as uint64 at first, and stops at the first problem.
        let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
        let is_out_of_range = !digits.starts_with('+')
            && digits.parse::<u64>().map_or_else(|e| *e.kind() == IntErrorKind::PosOverflow, |_| true);
        let what = if is_out_of_range { "value out of range" } else { "invalid syntax" };
        anyhow!("strconv.ParseInt: parsing {}: {what}", quote_bytes(value))
    })
}

/// Replaces the samples of `dst` on the time range of `update` with the ones of `update`. The timestamps of both must be sorted.
pub(super) fn merge_result(dst: &mut Series, update: &Series) {
    let (Some(&first), Some(&last)) = (update.timestamps.first(), update.timestamps.last()) else { return };
    let start = dst.timestamps.partition_point(|&ts| ts < first);
    let end = start + dst.timestamps[start..].partition_point(|&ts| ts <= last);
    dst.timestamps.splice(start..end, update.timestamps.iter().copied());
    dst.values.splice(start..end, update.values.iter().copied());
}

#[cfg(test)]
#[path = "series_update_tests.rs"]
mod tests;
