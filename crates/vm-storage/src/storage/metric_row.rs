//! A sample with its metric name.
use anyhow::{Context, Result, ensure};
use vm_encoding::encoding;

use super::metric_name::{MetricName, marshal_metric_group_raw};
use super::quote::quote_bytes;
use crate::tenant::Tenant;

/// A sample to insert into the storage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricRow {
    /// The name marshaled with [`marshal_metric_name_raw`](super::metric_name::marshal_metric_name_raw).
    pub metric_name_raw: Vec<u8>,
    pub timestamp: i64,
    pub value: f64,
}

/// A [`MetricRow`] which refers to its name, for example to a part of a received block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MetricRowRef<'a> {
    pub metric_name_raw: &'a [u8],
    pub timestamp: i64,
    pub value: f64,
}

impl<'a> MetricRowRef<'a> {
    /// Unmarshals a row from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &'a [u8]) -> Result<(Self, &'a [u8])> {
        let (metric_name_raw, n) = encoding::unmarshal_bytes(src).context("cannot unmarshal MetricName")?;
        let tail = &src[n..];
        ensure!(tail.len() >= 8, "cannot unmarshal Timestamp: want 8 bytes; have {} bytes", tail.len());
        let timestamp = encoding::unmarshal_uint64(tail) as i64;
        let tail = &tail[8..];
        ensure!(tail.len() >= 8, "cannot unmarshal Value: want 8 bytes; have {} bytes", tail.len());
        let value = f64::from_bits(encoding::unmarshal_uint64(tail));
        Ok((Self { metric_name_raw, timestamp, value }, &tail[8..]))
    }

    pub fn to_owned(self) -> MetricRow {
        MetricRow { metric_name_raw: self.metric_name_raw.to_vec(), timestamp: self.timestamp, value: self.value }
    }
}

impl MetricRow {
    pub fn as_ref(&self) -> MetricRowRef<'_> {
        MetricRowRef { metric_name_raw: &self.metric_name_raw, timestamp: self.timestamp, value: self.value }
    }

    /// Appends marshaled `self` to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        marshal_metric_row(dst, &self.metric_name_raw, self.timestamp, self.value);
    }

    /// Unmarshals a row from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        MetricRowRef::unmarshal(src).map(|(row, tail)| (row.to_owned(), tail))
    }
}

/// Appends a marshaled [`MetricRow`] to `dst`.
pub fn marshal_metric_row(dst: &mut Vec<u8>, metric_name_raw: &[u8], timestamp: i64, value: f64) {
    encoding::marshal_bytes(dst, metric_name_raw);
    encoding::marshal_uint64(dst, timestamp as u64);
    encoding::marshal_uint64(dst, value.to_bits());
}

/// Appends up to `max_rows` rows unmarshaled from `src` to `dst`, and leaves the rest in `src`.
///
/// `src` starts with the broken row on error.
pub fn unmarshal_metric_rows<'a>(dst: &mut Vec<MetricRowRef<'a>>, src: &mut &'a [u8], max_rows: usize) -> Result<()> {
    for _ in 0..max_rows {
        if src.is_empty() {
            break;
        }
        let (row, tail) = MetricRowRef::unmarshal(src)?;
        dst.push(row);
        *src = tail;
    }
    Ok(())
}

impl std::fmt::Display for MetricRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut mn = MetricName::default();
        match mn.unmarshal_raw(&self.metric_name_raw) {
            Ok(()) => write!(f, "{mn}")?,
            Err(_) => f.write_str(&String::from_utf8_lossy(&self.metric_name_raw))?,
        }
        write!(f, " (Timestamp={}, Value={:.6})", self.timestamp, self.value)
    }
}

/// Returns human-readable representation of the raw metric name.
pub(super) fn user_readable_metric_name(metric_name_raw: &[u8]) -> String {
    let mut mn = MetricName::default();
    match mn.unmarshal_raw(metric_name_raw) {
        Ok(()) => mn.to_string(),
        Err(e) => format!("cannot unmarshal metricNameRaw {}: {e:#}", quote_bytes(metric_name_raw)),
    }
}

/// Splits the raw metric name into labels with the tenant and the metric group, if the group is stored after non-empty labels.
///
/// Otherwise the whole name is returned as labels. The original name can be restored with [`join_metric_name_raw`].
pub(super) fn split_metric_name_raw(metric_name_raw: &[u8]) -> (&[u8], &[u8]) {
    let mut src = metric_name_raw.get(Tenant::SIZE..).unwrap_or_default();
    while let Some((key, value, tail)) = split_raw_tag(src) {
        if tail.is_empty() {
            let labels = &metric_name_raw[..metric_name_raw.len() - src.len()];
            if key.is_empty() && !value.is_empty() && labels.len() > Tenant::SIZE {
                return (labels, value);
            }
            break;
        }
        src = tail;
    }
    (metric_name_raw, &[])
}

fn split_raw_tag(src: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let split = |src: &'_ [u8]| -> Option<(usize, usize)> {
        let len = usize::from(u16::from_be_bytes(*src.first_chunk()?));
        (src.len() >= 2 + len).then_some((2, 2 + len))
    };
    let (start, key_end) = split(src)?;
    let (value_start, value_end) = split(&src[key_end..])?;
    Some((&src[start..key_end], &src[key_end + value_start..key_end + value_end], &src[key_end + value_end..]))
}

/// Replaces `dst` with the raw metric name.
pub(super) fn join_metric_name_raw(dst: &mut Vec<u8>, labels: &[u8], metric_group: &[u8]) {
    dst.clear();
    dst.extend_from_slice(labels);
    marshal_metric_group_raw(dst, metric_group);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::go_rand::Rand;
    use crate::storage::metric_name::marshal_metric_name_raw;
    use crate::testutil::tenant;

    #[test]
    fn metric_row_marshal_unmarshal() {
        // Go generates random rows with testing/quick.
        let mut rng = Rand::new(1);
        let mut buf = Vec::new();
        for _ in 0..1000 {
            let mr1 = MetricRow {
                metric_name_raw: (0..rng.intn(50)).map(|_| rng.intn(256) as u8).collect(),
                timestamp: rng.int63() - rng.int63(),
                value: rng.norm_float64() * 1e30,
            };
            buf.clear();
            mr1.marshal(&mut buf);
            let (mr2, tail) = MetricRow::unmarshal(&buf).unwrap_or_else(|e| panic!("cannot unmarshal mr1={mr1}: {e}"));
            assert!(tail.is_empty(), "non-empty tail returned after unmarshaling mr1={mr1}");
            assert_eq!(mr1, mr2);
            for len in 0..buf.len() {
                assert!(MetricRow::unmarshal(&buf[..len]).is_err());
            }
        }
    }

    #[test]
    fn split_and_join_metric_name_raw() {
        fn raw(labels: &[(&str, &str)]) -> Vec<u8> {
            let mut dst = Vec::new();
            marshal_metric_name_raw(&mut dst, tenant(), labels.iter().map(|(k, v)| (k.as_bytes(), v.as_bytes())));
            dst
        }
        let f = |metric_name_raw: &[u8], labels: &[u8], metric_group: &str| {
            assert_eq!(split_metric_name_raw(metric_name_raw), (labels, metric_group.as_bytes()));
            let mut dst = b"garbage".to_vec();
            join_metric_name_raw(&mut dst, labels, metric_group.as_bytes());
            assert_eq!(dst, metric_name_raw);
        };
        let labels = [("host", "a"), ("dc", "b")];
        f(&raw(&[labels[0], labels[1], ("", "cpu")]), &raw(&labels), "cpu");
        // The group isn't at the end.
        for name in [
            raw(&[("", "cpu"), labels[0]]),
            raw(&labels),
            raw(&[("", "cpu")]),
            Vec::new(),
            // Empty group and invalid names.
            [&raw(&labels)[..], &[0, 0, 0, 0]].concat(),
            b"garbage".to_vec(),
            b"\0".to_vec(),
            [&raw(&labels)[..], &[0, 0, 0, 5, 1]].concat(),
        ] {
            f(&name, &name, "");
        }
    }
}
