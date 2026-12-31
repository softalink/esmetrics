//! Encoding of keys in the inverted index, which is shared by tag filters and the index itself.
use anyhow::{Context, Result, anyhow, bail, ensure};
use esm_encoding::encoding;

use crate::tenant::Tenant;

/// Prefix for MetricName->TSID entries.
pub const NS_PREFIX_METRIC_NAME_TO_TSID: u8 = 0;
/// Prefix for Tag->MetricID entries.
pub const NS_PREFIX_TAG_TO_METRIC_IDS: u8 = 1;
/// Prefix for MetricID->TSID entries.
pub const NS_PREFIX_METRIC_ID_TO_TSID: u8 = 2;
/// Prefix for MetricID->MetricName entries.
pub const NS_PREFIX_METRIC_ID_TO_METRIC_NAME: u8 = 3;
/// Prefix for deleted MetricID entries.
pub const NS_PREFIX_DELETED_METRIC_ID: u8 = 4;
/// Prefix for Date->MetricID entries.
pub const NS_PREFIX_DATE_TO_METRIC_ID: u8 = 5;
/// Prefix for (Date,Tag)->MetricID entries.
pub const NS_PREFIX_DATE_TAG_TO_METRIC_IDS: u8 = 6;
/// Prefix for (Date,MetricName)->TSID entries.
pub const NS_PREFIX_DATE_METRIC_NAME_TO_TSID: u8 = 7;
/// Prefix for (Date,MetricID)->TSID entries.
pub const NS_PREFIX_DATE_METRIC_ID_TO_TSID: u8 = 8;
/// Prefix for (Date,MetricID)->MetricName entries.
pub const NS_PREFIX_DATE_METRIC_ID_TO_METRIC_NAME: u8 = 9;

/// The tag key for reverse metric names used for speeding up searching
/// for Graphite wildcards with suffix matching small number of time series, i.e. `*.bar.baz`.
///
/// It is expected that the given key isn't used by users.
pub const GRAPHITE_REVERSE_TAG_KEY: &[u8] = b"\xff";

/// The prefix for composite tag, which is used for speeding up searching
/// for composite filters, which contain `{__name__="<metric_name>"}` filter.
///
/// It is expected that the given prefix isn't used by users.
pub const COMPOSITE_TAG_KEY_PREFIX: u8 = b'\xfe';

pub(super) const ESCAPE_CHAR: u8 = 0;
pub(super) const TAG_SEPARATOR_CHAR: u8 = 1;
pub const KV_SEPARATOR_CHAR: u8 = 2;

pub fn marshal_common_prefix(dst: &mut Vec<u8>, ns_prefix: u8, tenant: Tenant) {
    dst.push(ns_prefix);
    dst.extend_from_slice(&tenant.to_be_bytes());
}

/// Appends the key for the tag `key` of the metric `name` to `dst`.
pub fn marshal_composite_tag_key(dst: &mut Vec<u8>, name: &[u8], key: &[u8]) {
    dst.push(COMPOSITE_TAG_KEY_PREFIX);
    encoding::marshal_bytes(dst, name);
    dst.extend_from_slice(key);
}

/// Returns the metric name and the tag key from the key created by [`marshal_composite_tag_key`].
pub fn unmarshal_composite_tag_key(src: &[u8]) -> Result<(&[u8], &[u8])> {
    let Some((&prefix, tail)) = src.split_first() else {
        bail!("composite tag key cannot be empty");
    };
    ensure!(prefix == COMPOSITE_TAG_KEY_PREFIX, "missing composite tag key prefix in {src:?}");
    let (name, n) = encoding::unmarshal_bytes(tail)
        .ok_or_else(|| anyhow!("cannot unmarshal metric name from composite tag key {src:?}"))?;
    Ok((name, &tail[n..]))
}

/// Appends reversed `src` to `dst`.
pub fn reverse_bytes(dst: &mut Vec<u8>, src: &[u8]) {
    dst.extend(src.iter().rev());
}

/// Appends escaped `src` followed by the tag separator to `dst`.
pub fn marshal_tag_value(dst: &mut Vec<u8>, src: &[u8]) {
    marshal_tag_value_no_trailing_tag_separator(dst, src);
    dst.push(TAG_SEPARATOR_CHAR);
}

pub fn marshal_tag_value_no_trailing_tag_separator(dst: &mut Vec<u8>, src: &[u8]) {
    // fold() without early exit is vectorized.
    if !src.iter().fold(false, |acc, &ch| acc | (ch <= KV_SEPARATOR_CHAR)) {
        // Fast path.
        dst.extend_from_slice(src);
        return;
    }
    for &ch in src {
        match ch {
            ESCAPE_CHAR => dst.extend_from_slice(&[ESCAPE_CHAR, b'0']),
            TAG_SEPARATOR_CHAR => dst.extend_from_slice(&[ESCAPE_CHAR, b'1']),
            KV_SEPARATOR_CHAR => dst.extend_from_slice(&[ESCAPE_CHAR, b'2']),
            _ => dst.push(ch),
        }
    }
}

/// Appends the value stored by [`marshal_tag_value`] to `dst` and returns the rest of `src`.
pub fn unmarshal_tag_value<'a>(dst: &mut Vec<u8>, src: &'a [u8]) -> Result<&'a [u8]> {
    let n = src.iter().position(|&ch| ch == TAG_SEPARATOR_CHAR).context("cannot find the end of tag value")?;
    unescape_tag_value(dst, &src[..n])?;
    Ok(&src[n + 1..])
}

/// Appends the value stored by [`marshal_tag_value_no_trailing_tag_separator`] to `dst`.
pub(super) fn unescape_tag_value(dst: &mut Vec<u8>, mut b: &[u8]) -> Result<()> {
    while let Some(n) = b.iter().position(|&ch| ch == ESCAPE_CHAR) {
        dst.extend_from_slice(&b[..n]);
        dst.push(match b.get(n + 1) {
            Some(b'0') => ESCAPE_CHAR,
            Some(b'1') => TAG_SEPARATOR_CHAR,
            Some(b'2') => KV_SEPARATOR_CHAR,
            Some(&ch) => bail!("unsupported escaped char: {}", char::from(ch)),
            None => bail!("missing escaped char"),
        });
        b = &b[n + 2..];
    }
    dst.extend_from_slice(b);
    Ok(())
}

/// Returns true if the tag key is created by the index itself.
pub(super) fn is_artificial_tag_key(key: &[u8]) -> bool {
    key == GRAPHITE_REVERSE_TAG_KEY || key.first() == Some(&COMPOSITE_TAG_KEY_PREFIX)
}

#[cfg(test)]
mod tests {
    #[test]
    fn reverse_bytes() {
        let f = |s: &str, expected: &str| {
            let mut result = Vec::new();
            super::reverse_bytes(&mut result, s.as_bytes());
            assert_eq!(result, expected.as_bytes(), "{s:?}");
        };
        f("", "");
        f("a", "a");
        f("av", "va");
        f("foo.bar", "rab.oof");
    }
}
