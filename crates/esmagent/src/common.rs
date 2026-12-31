//! `app/vmagent/common`: what the handlers of the protocols share.
use std::sync::Arc;

use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_http::tenantmetrics::CounterMap;
use esm_protocol::prommetadata;
use esm_protocol::prompb::{Label, MetricMetadata, Sample, TimeSeries, WriteRequest};
use esm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};
use esm_protocol::protoparser::rows::Rows;
use esm_runtime::metrics::{Counter, Histogram, get_or_create_counter, get_or_create_histogram};

use crate::remotewrite;
use crate::series::{SeriesBuf, borrow_labels, get_rows_count};

/// The counters of a protocol.
pub(crate) struct ProtocolMetrics {
    rows_inserted: Arc<Counter>,
    rows_per_insert: Arc<Histogram>,
    metadata_inserted: Option<Arc<Counter>>,
    /// `None` for the protocols whose servers don't know tenants.
    rows_tenant_inserted: Option<&'static CounterMap>,
    metadata_tenant_inserted: Option<&'static CounterMap>,
}

impl ProtocolMetrics {
    pub fn new(
        protocol: &str,
        rows_tenant_inserted: Option<&'static CounterMap>,
        metadata_tenant_inserted: Option<&'static CounterMap>,
    ) -> Self {
        let counter =
            |name: &str| get_or_create_counter(&format!("vmagent_{name}_inserted_total{{type=\"{protocol}\"}}"));
        Self {
            rows_inserted: counter("rows"),
            rows_per_insert: get_or_create_histogram(&format!("vmagent_rows_per_insert{{type=\"{protocol}\"}}")),
            metadata_inserted: metadata_tenant_inserted.map(|_| counter("metadata")),
            rows_tenant_inserted,
            metadata_tenant_inserted,
        }
    }

    pub fn add_rows(&self, at: Option<&Token>, n: usize) {
        self.rows_inserted.add(n as u64);
        if let (Some(at), Some(counters)) = (at, self.rows_tenant_inserted) {
            counters.get(at).add(n as u64);
        }
        self.rows_per_insert.update(n as f64);
    }

    fn add_metadata(&self, at: Option<&Token>, n: usize) {
        if let Some(counter) = &self.metadata_inserted {
            counter.add(n as u64);
        }
        if let (Some(at), Some(counters)) = (at, self.metadata_tenant_inserted) {
            counters.get(at).add(n as u64);
        }
    }

    /// Sends series and counts them.
    pub fn push(&self, at: Option<&Token>, tss: &[TimeSeries<'_, '_>]) -> Result<()> {
        push(at, tss, &[])?;
        self.add_rows(at, get_rows_count(tss));
        Ok(())
    }

    /// Sends series and metadata, and counts them.
    pub fn push_with_metadata(
        &self,
        at: Option<&Token>,
        tss: &[TimeSeries<'_, '_>],
        mms: &[MetricMetadata<'_>],
    ) -> Result<()> {
        push(at, tss, mms)?;
        self.add_rows(at, get_rows_count(tss));
        self.add_metadata(at, mms.len());
        Ok(())
    }

    /// Sends a remote write message, adding `extra_labels` to its series.
    pub fn push_write_request(
        &self,
        at: Option<&Token>,
        wr: &WriteRequest<'_>,
        extra_labels: &[Label<'_>],
    ) -> Result<()> {
        let mms = if prommetadata::is_enabled() { &wr.metadata[..] } else { &[] };
        let tss: Vec<TimeSeries<'_, '_>> = wr.timeseries().collect();
        if extra_labels.is_empty() {
            return self.push_with_metadata(at, &tss, mms);
        }
        let mut buf = SeriesBuf::for_series(&tss, extra_labels.len());
        for ts in &tss {
            buf.labels.extend(borrow_labels(ts.labels));
            buf.labels.extend(borrow_labels(extra_labels));
            buf.finish_series(ts.samples);
        }
        self.push_with_metadata(at, &buf.timeseries(), mms)
    }

    /// Sends the rows of the protocols with one sample per row: graphite, OpenTSDB and CSV.
    pub fn push_rows(&self, at: Option<&Token>, rows: &Rows<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
        let samples: Vec<Sample> = rows.iter().map(|r| Sample { value: r.value, timestamp: r.timestamp }).collect();
        let mut buf = SeriesBuf::default();
        for (r, sample) in rows.iter().zip(&samples) {
            buf.labels.push(Label::new("__name__", r.metric));
            buf.labels.extend(borrow_labels(r.tags));
            buf.labels.extend(borrow_labels(extra_labels));
            buf.finish_series(std::slice::from_ref(sample));
        }
        self.push(at, &buf.timeseries())
    }
}

/// Declares the metrics of a protocol, registered at start like Go's package variables.
macro_rules! protocol_metrics {
    ($ident:ident, $protocol:literal) => {
        protocol_metrics!(@ $ident, $protocol, None, None);
    };
    ($ident:ident, $protocol:literal, tenants) => {
        protocol_metrics!(@ $ident, $protocol, Some(protocol_metrics!(@map $protocol, "rows")), None);
    };
    ($ident:ident, $protocol:literal, tenants, metadata) => {
        protocol_metrics!(@ $ident, $protocol,
            Some(protocol_metrics!(@map $protocol, "rows")), Some(protocol_metrics!(@map $protocol, "metadata")));
    };
    (@map $protocol:literal, $what:literal) => {{
        static MAP: esm_http::tenantmetrics::CounterMap = esm_http::tenantmetrics::CounterMap::new(
            concat!("vmagent_tenant_inserted_", $what, "_total{type=\"", $protocol, "\"}"));
        &MAP
    }};
    (@ $ident:ident, $protocol:literal, $rows:expr, $metadata:expr) => {
        static $ident: std::sync::LazyLock<crate::common::ProtocolMetrics> =
            std::sync::LazyLock::new(|| crate::common::ProtocolMetrics::new($protocol, $rows, $metadata));
        esm_runtime::inventory::submit! {
            esm_runtime::metrics::Init(|| { std::sync::LazyLock::force(&$ident); })
        }
    };
}
pub(crate) use protocol_metrics;

/// Sends the data to `-remoteWrite.url`. The error has the status code for the client.
pub(crate) fn push(at: Option<&Token>, tss: &[TimeSeries<'_, '_>], mms: &[MetricMetadata<'_>]) -> Result<()> {
    if remotewrite::try_push(at, tss, mms) { Ok(()) } else { Err(remotewrite::queue_full_http_retry_error()) }
}

/// The `extra_label` query args and the Pushgateway-style labels of the path.
pub(crate) fn extra_labels(req: &Request) -> Result<Vec<Label<'static>>> {
    let (_, args) = parse_request_uri(&req.request_uri);
    get_extra_labels(&req.url.path, &args)
}

pub(crate) fn content_encoding(req: &Request) -> String {
    req.header("Content-Encoding").to_owned()
}
