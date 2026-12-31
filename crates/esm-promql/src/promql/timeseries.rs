//! The result series of a query (`timeseries.go` and the series helpers of `exec.go`).
use std::fmt;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use esm_encoding::encoding::{marshal_uint16, marshal_uint64, unmarshal_uint16, unmarshal_uint64};
use esm_runtime::{gofmt, panicf};

use crate::gocompat::sort::sort_slice;
use crate::product::Tenant;
use crate::storage::{MetricName, Tag};

/// A series of values at the given timestamps.
#[derive(Clone, Debug, Default)]
pub struct Timeseries {
    pub metric_name: MetricName,
    pub values: Vec<f64>,
    /// Shared between all the series with the same time grid.
    pub timestamps: Arc<[i64]>,
}

impl fmt::Display for Timeseries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MetricName={}, Values={:?}, Timestamps={:?}", self.metric_name, self.values, self.timestamps)
    }
}

/// Appends marshaled `tss` to `dst`, unless the result would exceed `max_size` bytes.
pub fn marshal_timeseries_fast(dst: &mut Vec<u8>, tss: &mut [Timeseries], max_size: usize, step: i64) {
    if tss.is_empty() {
        marshal_uint64(dst, 0);
        marshal_uint64(dst, 0);
        return;
    }

    // Timestamps are stored only once for all the tss, since they must be identical.
    assert_identical_timestamps(tss, step);
    let timestamps = tss[0].timestamps.clone();

    let mut size = 8 + 8 + 8 * timestamps.len() + 8 * tss.len() * timestamps.len();
    size += tss.iter().map(|ts| marshaled_fast_metric_name_size(&ts.metric_name)).sum::<usize>();
    if size > max_size {
        return;
    }
    dst.reserve(size);

    marshal_uint64(dst, tss.len() as u64);
    marshal_uint64(dst, timestamps.len() as u64);
    dst.extend(timestamps.iter().flat_map(|t| t.to_le_bytes()));
    for ts in tss.iter() {
        dst.extend(ts.values.iter().flat_map(|v| v.to_le_bytes()));
    }
    for ts in tss.iter() {
        marshal_metric_name_fast(dst, &ts.metric_name);
    }
}

fn split_words<'a>(src: &mut &'a [u8], len: u64, what: &str) -> Result<impl Iterator<Item = [u8; 8]> + 'a> {
    let size = len.checked_mul(8).filter(|&n| n <= src.len() as u64);
    let Some(size) = size else {
        bail!("cannot unmarshal {what}; got {} bytes; want at least {} bytes", src.len(), len.saturating_mul(8));
    };
    let (head, tail) = src.split_at(size as usize);
    *src = tail;
    Ok(head.as_chunks::<8>().0.iter().copied())
}

/// Unmarshals series marshaled by [`marshal_timeseries_fast`].
pub fn unmarshal_timeseries_fast(src: &[u8]) -> Result<Vec<Timeseries>> {
    if src.len() < 16 {
        bail!("cannot unmarshal timeseries from {} bytes; need at least 16 bytes", src.len());
    }
    let tss_len = unmarshal_uint64(src);
    let timestamps_len = unmarshal_uint64(&src[8..]);
    let mut src = &src[16..];

    let timestamps: Arc<[i64]> = split_words(&mut src, timestamps_len, "timestamps")?.map(i64::from_le_bytes).collect();

    // Every series takes at least its metric name.
    if tss_len > src.len() as u64 / 4 {
        bail!("cannot unmarshal {tss_len} timeseries from {} bytes", src.len());
    }
    let mut tss = Vec::with_capacity(tss_len as usize);
    for _ in 0..tss_len {
        let values = split_words(&mut src, timestamps_len, "values")?.map(f64::from_le_bytes).collect();
        tss.push(Timeseries { values, timestamps: timestamps.clone(), ..Default::default() });
    }
    for ts in &mut tss {
        src = unmarshal_metric_name_fast(&mut ts.metric_name, src)?;
    }

    if !src.is_empty() {
        bail!("unexpected non-empty tail left after unmarshaling {} timeseries; len(tail)={}", tss.len(), src.len());
    }
    Ok(tss)
}

fn marshaled_fast_metric_name_size(mn: &MetricName) -> usize {
    Tenant::SIZE + 4 + mn.metric_group.len() + mn.tags.iter().map(|t| 4 + t.key.len() + t.value.len()).sum::<usize>()
}

/// Appends marshaled `mn` to `dst`. See [`unmarshal_metric_name_fast`].
pub fn marshal_metric_name_fast(dst: &mut Vec<u8>, mn: &MetricName) {
    mn.tenant.marshal(dst);
    marshal_bytes_fast(dst, &mn.metric_group);
    marshal_uint16(dst, mn.tags.len() as u16);
    // There is no need in sorting tags - they must be sorted after unmarshaling.
    marshal_metric_tags_fast(dst, &mn.tags);
}

/// Unmarshals `mn` from `src` and returns the tail.
pub fn unmarshal_metric_name_fast<'a>(mn: &mut MetricName, src: &'a [u8]) -> Result<&'a [u8]> {
    mn.reset();
    let (tenant, src) = Tenant::unmarshal(src)?;
    mn.tenant = tenant;
    let (metric_group, mut src) = unmarshal_bytes_fast(src).context("cannot unmarshal MetricGroup")?;
    mn.metric_group.extend_from_slice(metric_group);
    if src.len() < 2 {
        bail!("not enough bytes for unmarshaling len(tags); need at least 2 bytes; got {} bytes", src.len());
    }
    let tags_len = unmarshal_uint16(src);
    src = &src[2..];
    mn.tags.reserve(usize::from(tags_len).min(src.len() / 4));
    for i in 0..tags_len {
        let (key, tail) = unmarshal_bytes_fast(src).with_context(|| format!("cannot unmarshal key for tag[{i}]"))?;
        let (value, tail) =
            unmarshal_bytes_fast(tail).with_context(|| format!("cannot unmarshal value for tag[{i}]"))?;
        src = tail;
        mn.tags.push(Tag { key: key.to_vec(), value: value.to_vec() });
    }
    Ok(src)
}

pub(crate) fn marshal_metric_tags_fast(dst: &mut Vec<u8>, tags: &[Tag]) {
    for tag in tags {
        marshal_bytes_fast(dst, &tag.key);
        marshal_bytes_fast(dst, &tag.value);
    }
}

/// Appends the canonical key of `mn` to `dst`, sorting its tags.
pub fn marshal_metric_name_sorted(dst: &mut Vec<u8>, mn: &mut MetricName) {
    marshal_bytes_fast(dst, &mn.metric_group);
    mn.tenant.marshal(dst);
    marshal_metric_tags_sorted(dst, mn);
}

pub(crate) fn marshal_metric_tags_sorted(dst: &mut Vec<u8>, mn: &mut MetricName) {
    sort_metric_tags(mn);
    marshal_metric_tags_fast(dst, &mn.tags);
}

fn marshal_bytes_fast(dst: &mut Vec<u8>, s: &[u8]) {
    if s.len() > usize::from(u16::MAX) {
        panicf!("BUG: s len {} cannot exceed {}", s.len(), u16::MAX);
    }
    marshal_uint16(dst, s.len() as u16);
    dst.extend_from_slice(s);
}

fn unmarshal_bytes_fast(src: &[u8]) -> Result<(&[u8], &[u8])> {
    if src.len() < 2 {
        bail!("cannot decode size form src={src:X?}; it must be at least 2 bytes");
    }
    let n = usize::from(unmarshal_uint16(src));
    let src = &src[2..];
    if src.len() < n {
        bail!("too short src={src:X?}; it must be at least {n} bytes");
    }
    Ok(src.split_at(n))
}

/// `metric_group{k="v", ...}`, sorting the tags of `mn`.
pub fn string_metric_name(mn: &mut MetricName) -> String {
    let mut s = String::from_utf8_lossy(&mn.metric_group).into_owned();
    s.push_str(&string_metric_tags(mn));
    s
}

pub fn string_metric_tags(mn: &mut MetricName) -> String {
    sort_metric_tags(mn);
    let mut s = String::from("{");
    for (i, tag) in mn.tags.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&String::from_utf8_lossy(&tag.key));
        s.push('=');
        s.push_str(&gofmt::quote(&String::from_utf8_lossy(&tag.value)));
    }
    s.push('}');
    s
}

fn assert_identical_timestamps(tss: &[Timeseries], step: i64) {
    let Some(golden) = tss.first() else { return };
    if golden.values.len() != golden.timestamps.len() {
        panicf!(
            "BUG: len(tsGolden.Values) must match len(tsGolden.Timestamps); got {} vs {}",
            golden.values.len(),
            golden.timestamps.len()
        );
    }
    for w in golden.timestamps.windows(2) {
        if w[1].wrapping_sub(w[0]) != step {
            panicf!("BUG: invalid step between timestamps; got {}; want {}", w[1].wrapping_sub(w[0]), step);
        }
    }
    for ts in tss {
        if ts.values.len() != golden.values.len() {
            panicf!("BUG: unexpected len(ts.Values); got {}; want {}", ts.values.len(), golden.values.len());
        }
        if !Arc::ptr_eq(&ts.timestamps, &golden.timestamps) && ts.timestamps != golden.timestamps {
            panicf!("BUG: timestamps mismatch; got {:?}; want {:?}", ts.timestamps, golden.timestamps);
        }
    }
}

pub(crate) fn sort_metric_tags(mn: &mut MetricName) {
    if !mn.tags.is_sorted_by(|a, b| a.key <= b.key) {
        sort_slice(&mut mn.tags, |a, b| a.key < b.key);
    }
}

/// Removes the series with all NaN values.
pub(crate) fn remove_empty_series(tss: &mut Vec<Timeseries>) {
    tss.retain(|ts| ts.values.iter().any(|v| !v.is_nan()));
}

pub(crate) fn sort_series_by_metric_name(tss: &mut [Timeseries]) {
    sort_slice(tss, |a, b| metric_name_less(&a.metric_name, &b.metric_name));
}

/// The tags of both names must be sorted.
pub(crate) fn metric_name_less(a: &MetricName, b: &MetricName) -> bool {
    if a.metric_group != b.metric_group {
        return a.metric_group < b.metric_group;
    }
    for (at, bt) in a.tags.iter().zip(&b.tags) {
        if at.key != bt.key {
            return at.key < bt.key;
        }
        if at.value != bt.value {
            return at.value < bt.value;
        }
    }
    a.tags.len() < b.tags.len()
}

#[cfg(test)]
#[path = "timeseries_tests.rs"]
mod tests;
