//! The per-protocol row counters.
use std::sync::Arc;

use esm_http::auth::Token;
use esm_http::tenantmetrics::CounterMap;
use esm_runtime::metrics::{Counter, Histogram, get_or_create_counter, get_or_create_histogram};

use super::At;

/// `vm_rows_inserted_total`, `vm_tenant_inserted_rows_total`, `vm_rows_per_insert` and `vm_metadata_rows_inserted_total` of a protocol.
pub(crate) struct ProtocolMetrics {
    rows_inserted: Arc<Counter>,
    rows_tenant_inserted: Option<CounterMap>,
    rows_per_insert: Arc<Histogram>,
    metadata_inserted: Option<Arc<Counter>>,
}

impl ProtocolMetrics {
    pub(crate) fn new(protocol: &str, tenant_metric: &'static str, has_metadata: bool) -> Self {
        Self {
            rows_inserted: get_or_create_counter(&format!("vm_rows_inserted_total{{type=\"{protocol}\"}}")),
            // Go doesn't have it for this protocol.
            rows_tenant_inserted: (protocol != "newrelic").then(|| CounterMap::new(tenant_metric)),
            rows_per_insert: get_or_create_histogram(&format!("vm_rows_per_insert{{type=\"{protocol}\"}}")),
            metadata_inserted: has_metadata
                .then(|| get_or_create_counter(&format!("vm_metadata_rows_inserted_total{{type=\"{protocol}\"}}"))),
        }
    }

    pub(crate) fn add_rows(&self, n: usize) {
        self.rows_inserted.add(n as u64);
        self.rows_per_insert.update(n as f64);
    }

    pub(super) fn add_tenant_rows(&self, at: &Token, n: u64) {
        if let Some(m) = &self.rows_tenant_inserted {
            m.get(at).add(n);
        }
    }

    /// Counts the rows of a block before they are written, see `InsertCtx::finish_block`.
    pub(crate) fn add_block(&self, at: At, n: usize) {
        self.add_rows(n);
        if let Some(at) = at {
            self.add_tenant_rows(&at, n as u64);
        }
    }

    pub(crate) fn add_metadata(&self, n: usize) {
        if let Some(c) = &self.metadata_inserted {
            c.add(n as u64);
        }
    }
}

/// Declares the metrics of a protocol, registered at start like Go's package variables.
macro_rules! protocol_metrics {
    ($ident:ident, $protocol:literal $(, $metadata:expr)?) => {
        static $ident: std::sync::LazyLock<crate::common::ProtocolMetrics> = std::sync::LazyLock::new(|| {
            let tenant_metric = concat!("vm_tenant_inserted_rows_total{type=\"", $protocol, "\"}");
            crate::common::ProtocolMetrics::new($protocol, tenant_metric, false $(|| $metadata)?)
        });
        esm_runtime::inventory::submit! {
            esm_runtime::metrics::Init(|| { std::sync::LazyLock::force(&$ident); })
        }
    };
}
pub(crate) use protocol_metrics;
