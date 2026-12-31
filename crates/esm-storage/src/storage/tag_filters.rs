//! Filters on tags, which are used for searching series in the inverted index.
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use esm_runtime::panicf;
use esm_util::stringsutil::limit_string_len;

use super::index_key::{
    COMPOSITE_TAG_KEY_PREFIX, GRAPHITE_REVERSE_TAG_KEY, NS_PREFIX_TAG_TO_METRIC_IDS, TAG_SEPARATOR_CHAR,
    marshal_common_prefix, marshal_tag_value, marshal_tag_value_no_trailing_tag_separator, reverse_bytes,
    unmarshal_composite_tag_key,
};
use super::quote::quote_bytes;
use crate::tenant::Tenant;

mod composite;
mod find;
mod matcher;
mod regexp_cache;

pub use composite::{
    COMPOSITE_FILTER_MISSING_CONVERSIONS, COMPOSITE_FILTER_SUCCESS_CONVERSIONS, convert_to_composite_tag_filterss,
    get_common_metric_name_for_tag_filterss,
};
use matcher::{FULL_MATCH_COST, Matcher};
use regexp_cache::{get_regexp_from_cache, simplify_regexp};
pub use regexp_cache::{
    regexp_cache_max_size_bytes, regexp_cache_misses, regexp_cache_requests, regexp_cache_size,
    regexp_cache_size_bytes, regexp_prefixes_cache_max_size_bytes, regexp_prefixes_cache_misses,
    regexp_prefixes_cache_requests, regexp_prefixes_cache_size, regexp_prefixes_cache_size_bytes,
};

/// The key for filters created from Graphite queries.
pub const GRAPHITE_TAG_KEY: &[u8] = b"__graphite__";

/// Filters used for filtering tags. A series must match all of them.
#[derive(Clone, Debug)]
pub struct TagFilters {
    /// Only the series of this tenant match.
    pub tenant: Tenant,
    pub tfs: Vec<TagFilter>,
    /// Common prefix for all the tag filters. Contains encoded [`NS_PREFIX_TAG_TO_METRIC_IDS`] and the tenant.
    pub common_prefix: Vec<u8>,
}

impl TagFilters {
    pub fn new(tenant: Tenant) -> Self {
        let mut common_prefix = Vec::with_capacity(1 + Tenant::SIZE);
        marshal_common_prefix(&mut common_prefix, NS_PREFIX_TAG_TO_METRIC_IDS, tenant);
        Self { tenant, tfs: Vec::new(), common_prefix }
    }

    /// Adds the given Graphite query that matches the given paths.
    pub fn add_graphite_query(&mut self, query: &[u8], paths: &[Vec<u8>], is_negative: bool) {
        self.tfs.push(TagFilter::from_graphite_query(&self.common_prefix, query, paths, is_negative));
    }

    /// Adds the given tag filter.
    ///
    /// Metric group must be encoded with empty key.
    pub fn add(&mut self, key: &[u8], value: &[u8], mut is_negative: bool, mut is_regexp: bool) -> Result<()> {
        const NON_EMPTY: &[u8] = b".+";
        let mut value = value;
        if value.is_empty() {
            // Substitute an empty tag value with the negative match of `.+` regexp
            // in order to filter out all the values with the given tag.
            is_negative = !is_negative;
            is_regexp = true;
            value = NON_EMPTY;
        }
        if is_regexp && value == b".*" {
            if !is_negative {
                // Skip tag filter matching anything, since it equals to no filter.
                return Ok(());
            }
            // Substitute negative tag filter matching anything with negative tag filter matching non-empty value
            // in order to filter out all the time series with the given key.
            value = NON_EMPTY;
        }

        let tf = TagFilter::new(&self.common_prefix, key, value, is_negative, is_regexp)
            .context("cannot initialize tagFilter")?;
        let needs_non_empty_filter = tf.is_negative && tf.is_empty_match;
        let graphite_reverse_suffix = tf.graphite_reverse_suffix.clone();
        self.tfs.push(tf);
        if needs_non_empty_filter {
            // We have {key!~"|foo"} tag filter, which matches non=empty key values.
            // So add {key=~".+"} tag filter in order to enforce this.
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/546 for details.
            let tf = TagFilter::new(&self.common_prefix, key, NON_EMPTY, false, true)
                .with_context(|| format!("cannot initialize {{{}=\".+\"}} tag filter", quote_bytes(key)))?;
            self.tfs.push(tf);
        }
        if !graphite_reverse_suffix.is_empty() {
            let mut re = quote_meta(&graphite_reverse_suffix);
            re.extend_from_slice(b".*");
            let tf = TagFilter::new(&self.common_prefix, GRAPHITE_REVERSE_TAG_KEY, &re, false, true)
                .context("cannot initialize reverse tag filter for Graphite wildcard")?;
            self.tfs.push(tf);
        }
        Ok(())
    }

    /// Removes all the filters and sets the tenant.
    pub fn reset(&mut self, tenant: Tenant) {
        *self = Self::new(tenant);
    }
}

/// Returns an error if any of `tfss` belongs to another tenant.
pub(super) fn check_tenant(tenant: Tenant, tfss: &[Arc<TagFilters>]) -> Result<()> {
    match tfss.iter().find(|tfs| tfs.tenant != tenant) {
        Some(tfs) => {
            let (a, b) = (tenant.to_string(), tfs.tenant.to_string());
            let [a, b] = [&a, &b].map(|s| s.trim_end_matches(", "));
            bail!("BUG: tag filters belong to different tenants: {a} and {b}")
        }
        None => Ok(()),
    }
}

/// Returns the tenant of the alternative sets of filters, or an error if they belong to different tenants.
pub(super) fn tenant_of(tfss: &[Arc<TagFilters>]) -> Result<Option<Tenant>> {
    let Some(tfs) = tfss.first() else { return Ok(None) };
    check_tenant(tfs.tenant, tfss)?;
    Ok(Some(tfs.tenant))
}

/// `regexp.QuoteMeta`
pub(super) fn quote_meta(s: &[u8]) -> Vec<u8> {
    let mut quoted = Vec::with_capacity(s.len());
    for &ch in s {
        if br"\.+*?()|[]{}^$".contains(&ch) {
            quoted.push(b'\\');
        }
        quoted.push(ch);
    }
    quoted
}

impl std::fmt::Display for TagFilters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let filters: Vec<_> = self.tfs.iter().map(ToString::to_string).collect();
        write!(f, "{{{}{}}}", self.tenant.filters_prefix(), filters.join(","))
    }
}

/// A filter used for filtering tags.
#[derive(Clone, Debug, Default)]
pub struct TagFilter {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub is_negative: bool,
    pub is_regexp: bool,

    /// The cost for matching a filter against a single string.
    pub match_cost: u64,

    /// The prefix for regexp filter if `is_regexp` is set.
    pub regexp_prefix: Vec<u8>,

    /// Contains either {[`NS_PREFIX_TAG_TO_METRIC_IDS`], tenant, key} or {`NS_PREFIX_DATE_TAG_TO_METRIC_IDS`, tenant, date, key}
    /// followed by `value` for a plain filter or by `regexp_prefix` for a regexp filter.
    pub prefix: Vec<u8>,

    /// `or` values obtained from regexp suffix if it equals to `foo|bar|...`
    ///
    /// The regexp prefix is stored in `regexp_prefix`.
    ///
    /// This list is also populated with matching Graphite metrics if the key is [`GRAPHITE_TAG_KEY`].
    pub or_suffixes: Vec<Vec<u8>>,

    /// Matches regexp suffix.
    re_suffix_match: Option<Arc<Matcher>>,

    /// Set to true for filters matching empty value.
    pub is_empty_match: bool,

    /// Contains reverse suffix for Graphite wildcard.
    /// I.e. for `{__name__=~"foo\\.[^.]*\\.bar\\.baz"}` the value will be `zab.rab.`
    pub graphite_reverse_suffix: Vec<u8>,
}

impl TagFilter {
    /// Creates a tag filter for the given `common_prefix`, `key` and `value`.
    ///
    /// `common_prefix` must contain either {[`NS_PREFIX_TAG_TO_METRIC_IDS`], tenant}
    /// or {`NS_PREFIX_DATE_TAG_TO_METRIC_IDS`, tenant, date}.
    ///
    /// If `is_negative` is set, then the tag filter matches all the values except the given one.
    ///
    /// If `is_regexp` is set, then the value is interpreted as anchored regexp, i.e. `^(value)$`.
    ///
    /// Metric group must be encoded in the value with empty key.
    pub fn new(common_prefix: &[u8], key: &[u8], value: &[u8], is_negative: bool, is_regexp: bool) -> Result<Self> {
        let mut tf = Self {
            key: key.to_vec(),
            value: value.to_vec(),
            is_negative,
            is_regexp,
            prefix: common_prefix.to_vec(),
            ..Self::default()
        };
        marshal_tag_value(&mut tf.prefix, key);

        let mut expr = String::new();
        if is_regexp {
            let value = std::str::from_utf8(value)
                .with_context(|| format!("invalid regexp {}: invalid UTF-8", quote_bytes(value)))?;
            let prefix;
            (prefix, expr) = simplify_regexp(value);
            if expr.is_empty() {
                tf.value = prefix.into_bytes();
                tf.is_regexp = false;
            } else {
                tf.regexp_prefix = prefix.into_bytes();
            }
        }
        if !tf.is_regexp {
            // tf contains plain value without regexp.
            // Add empty suffix in order to trigger fast path for or_suffixes
            // during the search for matching metricIDs.
            marshal_tag_value_no_trailing_tag_separator(&mut tf.prefix, &tf.value);
            tf.or_suffixes.push(Vec::new());
            tf.is_empty_match = tf.value.is_empty();
            tf.match_cost = FULL_MATCH_COST;
            return Ok(tf);
        }
        marshal_tag_value_no_trailing_tag_separator(&mut tf.prefix, &tf.regexp_prefix);
        let rcv = get_regexp_from_cache(&expr)?;
        tf.or_suffixes = rcv.or_values.iter().map(|v| v.as_bytes().to_vec()).collect();
        tf.match_cost = rcv.re_cost;
        tf.is_empty_match = tf.regexp_prefix.is_empty() && rcv.re_match.is_match(&[]);
        if !tf.is_negative && key.is_empty() && rcv.literal_suffix.contains(&b'.') {
            // Reverse suffix is needed only for non-negative regexp filters on __name__ that contains dots.
            reverse_bytes(&mut tf.graphite_reverse_suffix, &rcv.literal_suffix);
        }
        tf.re_suffix_match = Some(Arc::clone(&rcv.re_match));
        Ok(tf)
    }

    /// Creates a tag filter from the given Graphite query expanded to the given paths.
    pub fn from_graphite_query(common_prefix: &[u8], query: &[u8], paths: &[Vec<u8>], is_negative: bool) -> Self {
        let (regexp_prefix, mut or_suffixes) = get_common_prefix(paths);
        if or_suffixes.is_empty() {
            // Explicitly add empty path in order match zero metric names.
            or_suffixes.push(Vec::new());
        }
        // Sort suffixes for faster seek later.
        or_suffixes.sort_unstable();

        let mut prefix = common_prefix.to_vec();
        marshal_tag_value(&mut prefix, &[]);
        marshal_tag_value_no_trailing_tag_separator(&mut prefix, &regexp_prefix);
        let (matcher, match_cost) = Matcher::from_or_values(or_suffixes.clone());
        Self {
            key: GRAPHITE_TAG_KEY.to_vec(),
            value: query.to_vec(),
            is_negative,
            is_regexp: true, // this is needed for match_suffix
            match_cost,
            regexp_prefix,
            prefix,
            or_suffixes,
            re_suffix_match: Some(Arc::new(matcher)),
            ..Self::default()
        }
    }

    pub fn is_composite(&self) -> bool {
        self.key.first() == Some(&COMPOSITE_TAG_KEY_PREFIX)
    }

    /// Returns true if `self` must be applied before `other`.
    pub fn less(&self, other: &Self) -> bool {
        // Move composite filters to the top, since they usually match lower number of time series.
        // Move regexp filters to the bottom, since they require scanning all the entries for the given label.
        let sort_key =
            |tf: &Self| (!tf.is_composite(), tf.match_cost, tf.is_regexp, tf.or_suffixes.len(), tf.is_negative);
        (sort_key(self), &self.prefix) < (sort_key(other), &other.prefix)
    }

    fn get_op(&self, is_negative: bool) -> &'static str {
        match (is_negative, self.is_regexp) {
            (true, true) => "!~",
            (true, false) => "!=",
            (false, true) => "=~",
            (false, false) => "=",
        }
    }

    /// Appends marshaled filter to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        marshal_tag_value(dst, &self.key);
        marshal_tag_value(dst, &self.value);
        dst.extend_from_slice(&[u8::from(self.is_negative), u8::from(self.is_regexp)]);
    }

    /// Returns true if the filter matches the index entry `b`, which starts with `prefix`-like data.
    pub fn is_match(&self, b: &[u8]) -> Result<bool> {
        let is_match = match b.strip_prefix(&self.prefix[..]) {
            Some(suffix) => self.match_suffix(suffix)?,
            None => false,
        };
        Ok(is_match != self.is_negative)
    }

    /// Returns true if `b`, which goes after the prefix, matches the filter. It doesn't take into account `is_negative`.
    pub fn match_suffix(&self, b: &[u8]) -> Result<bool> {
        // Remove the trailing tag separator.
        let suffix = b.strip_suffix(&[TAG_SEPARATOR_CHAR]);
        ensure!(suffix.is_some(), "unexpected end of b; want {TAG_SEPARATOR_CHAR}; b={}", quote_bytes(b));
        let b = suffix.unwrap_or_default();
        Ok(match &self.re_suffix_match {
            Some(matcher) if self.is_regexp => matcher.is_match(b),
            _ => b.is_empty(),
        })
    }
}

impl std::fmt::Display for TagFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.fmt_with_op(f, self.get_op(self.is_negative))
    }
}

/// Displays the filter as if it isn't negative.
pub(super) struct Positive<'a>(pub(super) &'a TagFilter);

impl std::fmt::Display for Positive<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt_with_op(f, self.0.get_op(false))
    }
}

impl TagFilter {
    fn fmt_with_op(&self, f: &mut std::fmt::Formatter<'_>, op: &str) -> std::fmt::Result {
        let value = esm_runtime::gofmt::quote(&limit_string_len(&String::from_utf8_lossy(&self.value), 60));
        if self.key == GRAPHITE_REVERSE_TAG_KEY {
            return write!(f, "__graphite_reverse__{op}{value}");
        }
        if self.is_composite() {
            let (metric_name, key) = unmarshal_composite_tag_key(&self.key)
                .unwrap_or_else(|e| panicf!("BUG: cannot unmarshal composite tag key: {e:#}"));
            let (metric_name, key) = (String::from_utf8_lossy(metric_name), String::from_utf8_lossy(key));
            return write!(f, "composite({metric_name},{key}){op}{value}");
        }
        if self.key.is_empty() {
            return write!(f, "__name__{op}{value}");
        }
        write!(f, "{}{op}{value}", String::from_utf8_lossy(&self.key))
    }
}

/// Splits `ss` into the longest common prefix and the remaining suffixes.
fn get_common_prefix(ss: &[Vec<u8>]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let Some((first, rest)) = ss.split_first() else {
        return Default::default();
    };
    let len = rest.iter().fold(first.len(), |len, s| first[..len].iter().zip(s).take_while(|(a, b)| a == b).count());
    (first[..len].to_vec(), ss.iter().map(|s| s[len..].to_vec()).collect())
}

#[cfg(test)]
mod tests;
