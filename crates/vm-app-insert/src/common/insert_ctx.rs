//! `insert_ctx.go`: the labels of the current series and its way to the storage.
use anyhow::Result;
use vm_app_storage::{Sample, VMStorage};
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::rows::Rows;
use vm_storage::storage::metric_name::marshal_metric_name_raw;
use vm_storage::tenant::Tenant;
use vm_storage::timeserieslimits;
use vm_util::pool::Pool;

use super::writer::{MAX_MARSHALED_LEN, warn_unmarshalable};
use super::{ProtocolMetrics, Writer, recycle_vec, sort_labels_if_needed};
use crate::relabel::Relabeler;

/// How many samples are passed to the storage at once.
const SAMPLES_CHUNK: usize = 32;
/// Buffers bigger than these aren't kept for the next request.
const MAX_POOLED_LABELS: usize = 1024;
const MAX_POOLED_NAME_BYTES: usize = 64 * 1024;

static BUFFERS: Pool<(Vec<Label<'static>>, Vec<u8>)> = Pool::new(16);

/// Prepares series and writes them.
///
/// Fill [`Self::labels`] with [`Self::add_label`], then call [`Self::try_prepare_labels`] and
/// [`Self::write_series`]. [`Self::finish`] must be called at the end.
pub struct InsertCtx<'a, 's> {
    /// The labels of the current series. The metric name has an empty label name.
    pub labels: Vec<Label<'a>>,
    pub(crate) relabel: &'a Relabeler,
    /// The marshaled labels of the current series, without the metric name.
    pub(crate) name: Vec<u8>,
    pub(crate) writer: Writer<'s>,
}

impl<'a, 's> InsertCtx<'a, 's> {
    pub fn new(vms: &'s VMStorage, relabel: &'a Relabeler) -> Self {
        let (labels, name) = BUFFERS.get_or(Default::default);
        Self { labels, relabel, name, writer: Writer::new(vms) }
    }

    /// Adds a label. Labels without values are skipped, since they have no sense. An empty name
    /// stands for `__name__`.
    #[inline]
    pub fn add_label(&mut self, name: &'a (impl AsRef<[u8]> + ?Sized), value: &'a (impl AsRef<[u8]> + ?Sized)) {
        if !value.as_ref().is_empty() {
            self.labels.push(Label::new(name, value));
        }
    }

    /// Applies `-relabelConfig` and `-usePromCompatibleNaming` to the labels.
    pub fn apply_relabeling(&mut self) {
        self.relabel.apply(&mut self.labels);
    }

    /// Relabels, checks the limits and sorts the labels. False means the series must be skipped.
    pub fn try_prepare_labels(&mut self, has_relabeling: bool) -> bool {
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
    pub fn write_series(&mut self, samples: impl IntoIterator<Item = (i64, f64)>) -> Result<()> {
        // The limits have excluded long labels, unless the protocol doesn't check them.
        if self.labels.iter().any(|l| l.name.len() > MAX_MARSHALED_LEN || l.value.len() > MAX_MARSHALED_LEN) {
            warn_unmarshalable();
            return Ok(());
        }
        let is_name = |l: &Label<'_>| l.name.is_empty() || l.name.as_ref() == b"__name__";
        // The last metric name wins. It goes to the sample, the other labels are shared.
        let group_at = self.labels.iter().rposition(|l| is_name(l) && !l.value.is_empty());
        let rest = self.labels.iter().enumerate().filter(|(i, _)| Some(*i) != group_at);
        self.name.clear();
        marshal_metric_name_raw(&mut self.name, Tenant {}, rest.map(|(_, l)| (l.name.as_ref(), l.value.as_ref())));
        let metric_group = group_at.map_or(&[][..], |i| self.labels[i].value.as_ref());

        let mut chunk = [Sample { metric_group, timestamp: 0, value: 0.0 }; SAMPLES_CHUNK];
        let mut n = 0;
        for (timestamp, value) in samples {
            chunk[n] = Sample { metric_group, timestamp, value };
            n += 1;
            if n == SAMPLES_CHUNK {
                self.writer.write(&self.name, &chunk)?;
                n = 0;
            }
        }
        if n > 0 {
            self.writer.write(&self.name, &chunk[..n])?;
        }
        Ok(())
    }

    /// Flushes the written series. It fails if the storage is in read-only mode.
    pub fn finish(self) -> Result<()> {
        let Self { labels, mut name, writer, .. } = self;
        if labels.capacity() <= MAX_POOLED_LABELS && name.capacity() <= MAX_POOLED_NAME_BYTES {
            name.clear();
            BUFFERS.put((recycle_vec(labels), name));
        }
        writer.finish()
    }
}

/// Inserts the rows of the protocols with one sample per row: graphite, OpenTSDB and CSV.
pub(crate) fn insert_rows(metrics: &ProtocolMetrics, rows: &Rows<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
    let vms = vm_app_storage::storage();
    let relabel = Relabeler::load();
    let mut ctx = InsertCtx::new(&vms, &relabel);
    let has_relabeling = relabel.has_relabeling();
    for r in rows.iter() {
        ctx.labels.clear();
        ctx.add_label("", r.metric);
        for tag in r.tags {
            ctx.add_label(&tag.name, &tag.value);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if !ctx.try_prepare_labels(has_relabeling) {
            continue;
        }
        ctx.write_series([(r.timestamp, r.value)])?;
    }
    metrics.add_rows(rows.len());
    ctx.finish()
}
