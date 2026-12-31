//! `insert_ctx.go`: the labels of the current series and its way to the storage nodes.
use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use esm_http::auth::Token;
use esm_protocol::prompb::Label;
use esm_storage::storage::marshal_metric_row;
use esm_storage::storage::metric_name::{marshal_metric_group_raw, marshal_metric_name_raw};
use esm_storage::tenant::Tenant;
use esm_storage::timeserieslimits;
use esm_util::pool::Pool;

use super::tenant_labels::local_auth_token;
use super::{ProtocolMetrics, Sample, recycle_vec, sort_labels_if_needed};
use crate::netstorage::{BufRows, StorageNodesBucket, storage_nodes, warn_too_big_series};
use crate::relabel::Relabeler;

/// Go's limit on the length of label names and values; longer ones can't be marshaled.
const MAX_MARSHALED_LEN: usize = u16::MAX as usize;
/// Buffers bigger than these aren't kept for the next request.
const MAX_POOLED_LABELS: usize = 1024;
const MAX_POOLED_NAME_BYTES: usize = 64 * 1024;
const MAX_POOLED_BUF_BYTES: usize = 8 * 1024 * 1024;

/// The tenant of a request. If it is `None`, then every series has its tenant in the labels.
pub(crate) type At = Option<Token>;

/// Where the series are written: the storage nodes.
pub(crate) struct Target(Arc<StorageNodesBucket>);

impl Target {
    pub(crate) fn current() -> Self {
        Self(storage_nodes())
    }
}

/// The buffers of [`InsertCtx`].
#[derive(Default)]
struct Buffers {
    labels: Vec<Label<'static>>,
    name: Vec<u8>,
    /// The rows for every storage node.
    rows: Vec<BufRows>,
}

static BUFFERS: Pool<Buffers> = Pool::new(16);

/// The written rows by tenant. Rows of the same tenant usually follow each other.
#[derive(Default)]
struct TenantRows {
    current: Option<(Token, u64)>,
    others: HashMap<Token, u64>,
}

impl TenantRows {
    #[inline]
    fn add(&mut self, at: Token, n: u64) {
        if let Some((current, count)) = &mut self.current {
            if *current == at {
                *count += n;
                return;
            }
            *self.others.entry(*current).or_default() += *count;
        }
        self.current = Some((at, n));
    }

    fn report(self, metrics: &ProtocolMetrics) {
        for (at, n) in self.current.into_iter().chain(self.others) {
            metrics.add_tenant_rows(&at, n);
        }
    }
}

/// Prepares series and writes them to the storage nodes.
///
/// Fill [`Self::labels`] with [`Self::add_label`], then call [`Self::try_prepare_labels`] and [`Self::write_series`].
/// [`Self::finish`] must be called at the end.
pub(crate) struct InsertCtx<'a, 's> {
    /// The labels of the current series. The metric name has an empty label name.
    pub(crate) labels: Vec<Label<'a>>,
    pub(crate) relabel: &'a Relabeler,
    at: At,
    snb: &'s StorageNodesBucket,
    /// The marshaled name of the current series, which starts with the tenant.
    name: Vec<u8>,
    rows: Vec<BufRows>,
    tenant_rows: TenantRows,
    /// The length of the part of [`Self::name`] shared by several series, and its tenant. See [`Self::prepare_fields`].
    shared: (usize, Token),
}

impl<'a, 's> InsertCtx<'a, 's> {
    pub(crate) fn new(target: &'s Target, relabel: &'a Relabeler, at: At) -> Self {
        let Buffers { labels, name, mut rows } = BUFFERS.get_or(Default::default);
        rows.resize_with(target.0.sns.len(), Default::default);
        Self {
            labels: recycle_vec(labels),
            relabel,
            at,
            snb: &target.0,
            name,
            rows,
            tenant_rows: TenantRows::default(),
            shared: Default::default(),
        }
    }

    /// Adds a label. Labels without values are skipped, since they have no sense. An empty name
    /// stands for `__name__`.
    #[inline]
    pub(crate) fn add_label(&mut self, name: &'a (impl AsRef<[u8]> + ?Sized), value: &'a (impl AsRef<[u8]> + ?Sized)) {
        if !value.as_ref().is_empty() {
            self.labels.push(Label::new(name, value));
        }
    }

    /// Applies `-relabelConfig` and `-usePromCompatibleNaming` to the labels.
    pub(crate) fn apply_relabeling(&mut self) {
        self.relabel.apply(&mut self.labels);
    }

    /// Relabels, checks the limits and sorts the labels. False means the series must be skipped.
    pub(crate) fn try_prepare_labels(&mut self, has_relabeling: bool) -> bool {
        if has_relabeling {
            self.apply_relabeling();
        }
        if self.labels.is_empty() {
            return false;
        }
        if timeserieslimits::enabled()
            && timeserieslimits::is_exceeding(self.labels.iter().map(|l| (l.name.as_ref(), l.value.as_ref())))
        {
            return false;
        }
        sort_labels_if_needed(&mut self.labels);
        true
    }

    /// Writes (timestamp, value) samples of the series with the current labels.
    pub(crate) fn write_series(&mut self, samples: impl IntoIterator<Item = (i64, f64)>) -> Result<()> {
        let at = local_auth_token(self.at, &mut self.labels);
        self.write_series_for(at, samples)
    }

    /// [`Self::write_series`] for the tenant `at`.
    pub(crate) fn write_series_for(&mut self, at: Token, samples: impl IntoIterator<Item = (i64, f64)>) -> Result<()> {
        if !self.marshal_name(at) {
            return Ok(());
        }
        // Go hashes the same bytes, since it hashes the labels after it has marshaled them.
        let idx = self.snb.node_idx(&self.name);
        self.write_samples(at, idx, samples)
    }

    /// [`Self::write_series`] for the protocols where Go hashes the labels before it replaces the name `__name__` with an empty one.
    ///
    /// All the `vminsert` nodes must choose the same storage node for a series, so the name is hashed here as sent by the client.
    pub(crate) fn write_series_with_original_names(
        &mut self,
        samples: impl IntoIterator<Item = (i64, f64)>,
    ) -> Result<()> {
        let at = local_auth_token(self.at, &mut self.labels);
        if !self.marshal_name(at) {
            return Ok(());
        }
        let is_replaced = |l: &Label<'_>| l.name.as_ref() == b"__name__";
        if self.snb.sns.len() == 1 || !self.labels.iter().any(is_replaced) {
            let idx = self.snb.node_idx(&self.name);
            return self.write_samples(at, idx, samples);
        }
        let name_len = self.name.len();
        self.name.extend_from_within(..Tenant::SIZE);
        for s in self.labels.iter().flat_map(|l| [&l.name, &l.value]) {
            // `marshal_name` has checked the length.
            self.name.extend_from_slice(&(s.len() as u16).to_be_bytes());
            self.name.extend_from_slice(s);
        }
        let idx = self.snb.node_idx(&self.name[name_len..]);
        self.name.truncate(name_len);
        self.write_samples(at, idx, samples)
    }

    /// Marshals the name of the current series. Returns false if this is impossible.
    fn marshal_name(&mut self, at: Token) -> bool {
        // The limits have excluded long labels, unless the protocol doesn't check them.
        if self.labels.iter().any(|l| l.name.len() > MAX_MARSHALED_LEN || l.value.len() > MAX_MARSHALED_LEN) {
            warn_too_big_series();
            return false;
        }
        self.name.clear();
        let tenant = Tenant { account_id: at.account_id, project_id: at.project_id };
        let labels = self.labels.iter().map(|l| (l.name.as_ref(), l.value.as_ref()));
        marshal_metric_name_raw(&mut self.name, tenant, labels);
        true
    }

    fn write_samples(&mut self, at: Token, idx: usize, samples: impl IntoIterator<Item = (i64, f64)>) -> Result<()> {
        let mut n = 0;
        for (timestamp, value) in samples {
            self.rows[idx].add_row(self.snb, idx, |buf| {
                marshal_metric_row(buf, &self.name, timestamp, value);
                Ok(())
            })?;
            n += 1;
        }
        self.tenant_rows.add(at, n);
        Ok(())
    }

    /// Marshals the current labels, which [`Self::write_fields`] shares among series.
    pub(crate) fn prepare_fields(&mut self) {
        let at = local_auth_token(self.at, &mut self.labels);
        self.shared = if self.marshal_name(at) { (self.name.len(), at) } else { Default::default() };
    }

    /// Whether [`Self::prepare_fields`] has got any labels.
    pub(crate) fn has_shared_labels(&self) -> bool {
        self.shared.0 > Tenant::SIZE
    }

    /// Writes samples of the series with the labels marshaled by [`Self::prepare_fields`] and the metric groups of the samples.
    pub(crate) fn write_fields(&mut self, samples: &[Sample<'_>]) -> Result<()> {
        let (len, at) = self.shared;
        if len == 0 {
            return Ok(());
        }
        for s in samples {
            self.name.truncate(len);
            marshal_metric_group_raw(&mut self.name, s.metric_group);
            let idx = self.snb.node_idx(&self.name);
            self.write_samples(at, idx, [(s.timestamp, s.value)])?;
        }
        Ok(())
    }

    /// Counts the `rows` of the request and sends the written series to the storage nodes.
    pub(crate) fn finish(mut self, metrics: &ProtocolMetrics, rows: usize) -> Result<()> {
        metrics.add_rows(rows);
        std::mem::take(&mut self.tenant_rows).report(metrics);
        self.flush()
    }

    /// [`Self::finish`] for rows counted by [`ProtocolMetrics::add_block`].
    pub(crate) fn finish_block(mut self, metrics: &ProtocolMetrics) -> Result<()> {
        let tenant_rows = std::mem::take(&mut self.tenant_rows);
        let is_multitenant = self.at.is_none();
        self.flush()?;
        if is_multitenant {
            tenant_rows.report(metrics);
        }
        Ok(())
    }

    fn flush(self) -> Result<()> {
        let Self { labels, mut name, mut rows, snb, .. } = self;
        let result = snb.flush_bufs(&mut rows);
        if labels.capacity() <= MAX_POOLED_LABELS
            && name.capacity() <= MAX_POOLED_NAME_BYTES
            && rows.iter().map(|br| br.buf.capacity()).sum::<usize>() <= MAX_POOLED_BUF_BYTES
        {
            name.clear();
            BUFFERS.put(Buffers { labels: recycle_vec(labels), name, rows });
        }
        result
    }
}
