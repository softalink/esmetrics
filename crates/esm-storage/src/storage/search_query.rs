//! Search queries.
use anyhow::{Context, Result, bail, ensure};
use esm_encoding::encoding;
use esm_util::stringsutil::limit_string_len;

use super::block::Block;
use super::quote::quote_bytes;
use super::time::{TimeRange, timestamp_to_human_readable_format};
use crate::tenant::{DEFAULT_MAX_METRICS, Tenant};

/// A query for time series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchQuery {
    pub account_id: u32,
    pub project_id: u32,

    /// The tenants for multi-tenant queries. They exist only at runtime and aren't marshaled.
    pub tenant_tokens: Vec<TenantToken>,
    pub is_multi_tenant: bool,

    pub min_timestamp: i64,
    pub max_timestamp: i64,

    /// Alternative sets of filters.
    pub tag_filterss: Vec<Vec<SearchTagFilter>>,

    /// The maximum number of time series the search query can return.
    pub max_metrics: usize,
}

/// An (account id, project id) pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TenantToken {
    pub account_id: u32,
    pub project_id: u32,
}

impl TenantToken {
    /// Appends marshaled `self` to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        encoding::marshal_uint32(dst, self.account_id);
        encoding::marshal_uint32(dst, self.project_id);
    }
}

impl std::fmt::Display for TenantToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{{accountID={}, projectID={}}}", self.account_id, self.project_id)
    }
}

/// A single filter from [`SearchQuery`]. In Go it is called `TagFilter`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SearchTagFilter {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub is_negative: bool,
    pub is_regexp: bool,
}

impl SearchTagFilter {
    fn op(&self) -> &'static str {
        match (self.is_negative, self.is_regexp) {
            (true, true) => "!~",
            (true, false) => "!=",
            (false, true) => "=~",
            (false, false) => "=",
        }
    }

    /// Appends marshaled `self` to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        encoding::marshal_bytes(dst, &self.key);
        encoding::marshal_bytes(dst, &self.value);
        dst.push(u8::from(self.is_negative) << 1 | u8::from(self.is_regexp));
    }

    /// Unmarshals a filter from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        let (key, n) = encoding::unmarshal_bytes(src).context("cannot unmarshal Key")?;
        let src = &src[n..];
        let (value, n) = encoding::unmarshal_bytes(src).context("cannot unmarshal Value")?;
        let Some((&x, tail)) = src[n..].split_first() else {
            bail!("cannot unmarshal IsNegative+IsRegexp from empty src");
        };
        ensure!(x <= 3, "unexpected value for IsNegative+IsRegexp: {x}; must be in the range [0..3]");
        let tf = Self { key: key.to_vec(), value: value.to_vec(), is_negative: x & 2 != 0, is_regexp: x & 1 != 0 };
        Ok((tf, tail))
    }
}

impl std::fmt::Display for SearchTagFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = if self.key.is_empty() { "__name__".into() } else { String::from_utf8_lossy(&self.key) };
        let value = match std::str::from_utf8(&self.value) {
            Ok(value) => quote_bytes(limit_string_len(value, 60).as_bytes()),
            Err(_) => quote_bytes(&self.value),
        };
        write!(f, "{key}{}{value}", self.op())
    }
}

fn unmarshal_uint32<'a>(src: &'a [u8], name: &str) -> Result<(u32, &'a [u8])> {
    ensure!(src.len() >= 4, "cannot unmarshal {name}: too short src len: {}; must be at least 4 bytes", src.len());
    Ok((encoding::unmarshal_uint32(src), &src[4..]))
}

impl SearchQuery {
    /// Creates new search query for the given args. Zero `max_metrics` means [`DEFAULT_MAX_METRICS`].
    ///
    /// Go stores the tenant only in `tenant_tokens` and leaves the ids at 0:0. Here they are always the same.
    pub fn new(
        tenant: Tenant,
        start: i64,
        end: i64,
        tag_filterss: Vec<Vec<SearchTagFilter>>,
        max_metrics: usize,
    ) -> Self {
        let (account_id, project_id) = tenant.ids();
        Self {
            // This is needed for https://github.com/VictoriaMetrics/VictoriaMetrics/issues/5553
            min_timestamp: start.max(0),
            max_timestamp: end,
            tag_filterss,
            max_metrics: if max_metrics == 0 { DEFAULT_MAX_METRICS } else { max_metrics },
            account_id,
            project_id,
            tenant_tokens: vec![tenant.token()],
            is_multi_tenant: false,
        }
    }

    /// Creates a query for multiple tenants.
    pub fn new_multi_tenant(
        tenants: Vec<TenantToken>,
        start: i64,
        end: i64,
        tag_filterss: Vec<Vec<SearchTagFilter>>,
        max_metrics: usize,
    ) -> Self {
        Self {
            tenant_tokens: tenants,
            is_multi_tenant: true,
            min_timestamp: start.max(0),
            max_timestamp: end,
            tag_filterss,
            max_metrics,
            ..Self::default()
        }
    }

    pub fn time_range(&self) -> TimeRange {
        TimeRange { min_timestamp: self.min_timestamp, max_timestamp: self.max_timestamp }
    }

    /// Returns string representation of the tag filters.
    pub fn filters_strings(&self) -> Vec<String> {
        let to_string = |tfs: &Vec<SearchTagFilter>| {
            let filters: Vec<_> = tfs.iter().map(ToString::to_string).collect();
            format!("{{{}}}", filters.join(","))
        };
        self.tag_filterss.iter().map(to_string).collect()
    }

    /// Appends marshaled `self` without the tenant to `dst`. The tenant must be already marshaled to `dst`.
    pub fn marshal_without_tenant(&self, dst: &mut Vec<u8>) {
        encoding::marshal_var_int64(dst, self.min_timestamp);
        encoding::marshal_var_int64(dst, self.max_timestamp);
        encoding::marshal_var_uint64(dst, self.tag_filterss.len() as u64);
        for tfs in &self.tag_filterss {
            encoding::marshal_var_uint64(dst, tfs.len() as u64);
            tfs.iter().for_each(|tf| tf.marshal(dst));
        }
        encoding::marshal_uint32(dst, self.max_metrics as u32);
    }

    /// Unmarshals a query with the tenant from `src` and returns it with the rest of `src`.
    pub fn unmarshal(src: &[u8]) -> Result<(Self, &[u8])> {
        let (account_id, src) = unmarshal_uint32(src, "AccountID")?;
        let (project_id, src) = unmarshal_uint32(src, "ProjectID")?;
        let (min_timestamp, n) =
            encoding::unmarshal_var_int64(src).context("cannot unmarshal MinTimestamp from varint")?;
        let src = &src[n..];
        let (max_timestamp, n) =
            encoding::unmarshal_var_int64(src).context("cannot unmarshal MaxTimestamp from varint")?;
        let src = &src[n..];
        let (tfss_count, n) =
            encoding::unmarshal_var_uint64(src).context("cannot unmarshal the count of TagFilterss from uvarint")?;
        let mut src = &src[n..];
        let mut tag_filterss = Vec::new();
        for _ in 0..tfss_count {
            let (tfs_count, n) =
                encoding::unmarshal_var_uint64(src).context("cannot unmarshal the count of TagFilters from uvarint")?;
            src = &src[n..];
            let mut tfs = Vec::new();
            for j in 0..tfs_count {
                let (tf, tail) =
                    SearchTagFilter::unmarshal(src).with_context(|| format!("cannot unmarshal TagFilter #{j}"))?;
                tfs.push(tf);
                src = tail;
            }
            tag_filterss.push(tfs);
        }
        let (max_metrics, src) = unmarshal_uint32(src, "MaxMetrics")?;
        let sq = Self {
            account_id,
            project_id,
            tenant_tokens: vec![TenantToken { account_id, project_id }],
            is_multi_tenant: false,
            min_timestamp,
            max_timestamp,
            tag_filterss,
            max_metrics: max_metrics as usize,
        };
        Ok((sq, src))
    }
}

impl std::fmt::Display for SearchQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_multi_tenant {
            let tenants: Vec<_> = self.tenant_tokens.iter().map(ToString::to_string).collect();
            write!(f, "tenants=[{}]", tenants.join(","))?;
        } else {
            write!(f, "accountID={}, projectID={}", self.account_id, self.project_id)?;
        }
        let start = timestamp_to_human_readable_format(self.min_timestamp);
        let end = timestamp_to_human_readable_format(self.max_timestamp);
        write!(f, ", filters=[{}], timeRange=[{start}..{end}]", self.filters_strings().join(" "))
    }
}

/// A time series block for a single metric.
#[derive(Default)]
pub struct MetricBlock {
    pub metric_name: Vec<u8>,
    pub block: Block,
}

impl MetricBlock {
    /// Appends marshaled `self` to `dst`. `Block::marshal_data` must be called before.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        encoding::marshal_bytes(dst, &self.metric_name);
        self.block.marshal(dst);
    }

    /// Replaces `self` with the block unmarshaled from `src` and returns the rest of `src`.
    ///
    /// `Block::unmarshal_data` isn't called.
    pub fn unmarshal<'a>(&mut self, src: &'a [u8]) -> Result<&'a [u8]> {
        self.block.reset();
        let (metric_name, n) = encoding::unmarshal_bytes(src).context("cannot unmarshal MetricName")?;
        self.metric_name.clear();
        self.metric_name.extend_from_slice(metric_name);
        self.block.unmarshal(&src[n..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::go_rand::Rand;
    use crate::storage::tsid::Tsid;
    use crate::testutil::{HAS_TENANTS, tenant};

    /// Go generates random queries with testing/quick.
    fn random_query(rng: &mut Rand) -> SearchQuery {
        let random_bytes = |rng: &mut Rand| (0..rng.intn(50)).map(|_| rng.intn(256) as u8).collect::<Vec<_>>();
        let tag_filterss = (0..rng.intn(20))
            .map(|_| {
                (0..rng.intn(20))
                    .map(|_| SearchTagFilter {
                        key: random_bytes(rng),
                        value: random_bytes(rng),
                        is_negative: rng.intn(2) == 1,
                        is_regexp: rng.intn(2) == 1,
                    })
                    .collect()
            })
            .collect();
        let (account_id, project_id) = (rng.int63() as u32, rng.int63() as u32);
        SearchQuery {
            account_id,
            project_id,
            tenant_tokens: vec![TenantToken { account_id, project_id }],
            is_multi_tenant: false,
            min_timestamp: rng.int63() - rng.int63(),
            max_timestamp: rng.int63() - rng.int63(),
            tag_filterss,
            max_metrics: rng.int63() as u32 as usize,
        }
    }

    #[test]
    fn search_query_marshal_unmarshal() {
        let mut rng = Rand::new(0);
        let mut buf = Vec::new();
        for i in 0..1000 {
            let sq1 = random_query(&mut rng);
            buf.clear();
            TenantToken { account_id: sq1.account_id, project_id: sq1.project_id }.marshal(&mut buf);
            sq1.marshal_without_tenant(&mut buf);
            let (sq2, tail) = SearchQuery::unmarshal(&buf).unwrap();
            assert!(tail.is_empty(), "unexpected tail left after SearchQuery unmarshaling: {tail:?}");
            assert_eq!(sq1, sq2, "iteration {i}");
            for len in [0, 3, 7, buf.len() / 2, buf.len() - 1] {
                assert!(SearchQuery::unmarshal(&buf[..len]).is_err());
            }
        }
    }

    #[test]
    fn search_query_to_string() {
        let tf = |key: &str, value: &str, is_negative, is_regexp| SearchTagFilter {
            key: key.into(),
            value: value.into(),
            is_negative,
            is_regexp,
        };
        let tag_filterss =
            vec![vec![tf("", "foo", false, false), tf("a", "b\"", true, true)], vec![tf("c", "d", true, false)]];
        let mut sq = SearchQuery::new(tenant(), -1, 1000, tag_filterss, 0);
        assert_eq!((sq.min_timestamp, sq.max_metrics), (0, if HAS_TENANTS { 0 } else { 2_000_000_000 }));
        let filters = r#"filters=[{__name__="foo",a!~"b\""} {c!="d"}]"#;
        let tr = "timeRange=[1970-01-01T00:00:00Z..1970-01-01T00:00:01Z]";
        let (account_id, project_id) = tenant().ids();
        assert_eq!(sq.to_string(), format!("accountID={account_id}, projectID={project_id}, {filters}, {tr}"));
        sq.is_multi_tenant = true;
        sq.tenant_tokens = vec![TenantToken { account_id: 1, project_id: 2 }, TenantToken::default()];
        assert_eq!(
            sq.to_string(),
            format!("tenants=[{{accountID=1, projectID=2}},{{accountID=0, projectID=0}}], {filters}, {tr}")
        );
    }

    #[test]
    fn metric_block_marshal_unmarshal() {
        let mut mb = MetricBlock { metric_name: b"foo".to_vec(), ..MetricBlock::default() };
        mb.block.init(Tsid { metric_id: 1, ..Tsid::default() }, &[1, 2, 5], &[10, 30, 20], 0, 64);
        mb.block.marshal_data(0, 0);
        let mut buf = Vec::new();
        mb.marshal(&mut buf);
        buf.extend_from_slice(b"tail");
        let mut got = MetricBlock::default();
        assert_eq!(got.unmarshal(&buf).unwrap(), b"tail");
        got.block.unmarshal_data().unwrap();
        assert_eq!(got.metric_name, b"foo");
        assert_eq!(got.block.rows(), (&[1, 2, 5][..], &[10, 30, 20][..]));
        assert!(got.unmarshal(&buf[..20]).is_err());
    }
}
