//! `lib/protoparser/opentelemetry/stream`.
mod sanitize;

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Read;
use std::sync::{Arc, LazyLock, OnceLock};

use anyhow::{Context, Result, anyhow};
use esm_runtime::flagutil::{ArrayString, Bytes};
use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::{fatalf, flag};

use super::pb::{DecodeMetricsOptions, MetricMetadata, MetricPusher, decode_metrics_data};
use crate::prompb::{self, Label, Sample, WriteRequest};
use crate::protoparser::protoparserutil::read_uncompressed_data;
use sanitize::Naming;

flag!(MAX_REQUEST_SIZE: Bytes, "opentelemetry.maxRequestSize", Bytes::new(64 * 1024 * 1024),
    "The maximum size in bytes of a single OpenTelemetry request");
flag!(PROMOTE_SCOPE_METADATA: bool, "opentelemetry.promoteScopeMetadata", true,
    "Whether to promote OTel scope metadata (i.e. name, version, schema URL, and attributes) to metric labels.");
flag!(PROMOTE_ALL_RESOURCE_ATTRIBUTES: bool, "opentelemetry.promoteAllResourceAttributes", true,
    "Whether to promote all resource attributes to labels, except for the ones configured with 'opentelemetry.ignoreResourceAttributes'.");
flag!(PROMOTE_RESOURCE_ATTRIBUTES: ArrayString, "opentelemetry.promoteResourceAttributes", ArrayString::default(),
    "Promote specific list of resource attributes to labels.");
flag!(IGNORE_RESOURCE_ATTRIBUTES: ArrayString, "opentelemetry.ignoreResourceAttributes", ArrayString::default(),
    "Control which resource attributes to ignore, can only be set when 'opentelemetry.promoteAllResourceAttributes' is true.");

static ROWS_READ: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_rows_read_total{type=\"opentelemetry\"}"));
inventory::submit! { esm_runtime::metrics::Init(|| { LazyLock::force(&ROWS_READ); }) }

static DECODE_OPTIONS: OnceLock<DecodeMetricsOptions> = OnceLock::new();

/// Builds the decode options from the flags. Call it at startup, after parsing the flags.
pub fn init_decode_options() {
    decode_options();
}

fn decode_options() -> &'static DecodeMetricsOptions {
    DECODE_OPTIONS.get_or_init(|| {
        let all = *PROMOTE_ALL_RESOURCE_ATTRIBUTES.get();
        if all && !PROMOTE_RESOURCE_ATTRIBUTES.get().is_empty() {
            fatalf!("cannot set both '-opentelemetry.promoteAllResourceAttributes' and '-opentelemetry.promoteResourceAttributes'");
        }
        if !all && !IGNORE_RESOURCE_ATTRIBUTES.get().is_empty() {
            fatalf!("'-opentelemetry.ignoreResourceAttributes' can only be set when '-opentelemetry.promoteAllResourceAttributes' is true.");
        }
        let list = if all { IGNORE_RESOURCE_ATTRIBUTES.get() } else { PROMOTE_RESOURCE_ATTRIBUTES.get() };
        DecodeMetricsOptions {
            disable_scope_metadata: !*PROMOTE_SCOPE_METADATA.get(),
            disable_resource_attributes: !all,
            resource_attributes_list: list.iter().map(String::to_owned).collect(),
        }
    })
}

/// The buffered bytes of samples after which the callback is called.
const FLUSH_SIZE: usize = 4 * 1024 * 1024;

struct Context_<'a, F> {
    naming: Naming,
    wr: WriteRequest<'a>,
    labels: Vec<Label<'a>>,
    /// The bytes of the names and values buffered in `wr`.
    size: usize,
    series: u64,
    seen_metadata: HashSet<Cow<'a, [u8]>>,
    callback: F,
    first_err: Option<anyhow::Error>,
}

impl<'a, F: FnMut(&WriteRequest<'_>) -> Result<()>> Context_<'a, F> {
    fn flush(&mut self) {
        match (self.callback)(&self.wr) {
            Ok(()) => ROWS_READ.add(self.series),
            Err(e) => {
                self.first_err.get_or_insert(e);
            }
        }
        self.wr.reset();
        self.seen_metadata.clear();
        self.series = 0;
        self.size = 0;
    }
}

impl<'a, F: FnMut(&WriteRequest<'_>) -> Result<()>> MetricPusher<'a> for Context_<'a, F> {
    fn push_sample(
        &mut self,
        mm: &MetricMetadata<'a>,
        suffix: &str,
        labels: &[Label<'a>],
        timestamp_nsecs: u64,
        value: f64,
        flags: u32,
    ) {
        let mut name = self.naming.metric_name(mm);
        if !suffix.is_empty() {
            name.to_mut().extend_from_slice(suffix.as_bytes());
        }
        let value = if flags & 1 != 0 { esm_encoding::decimal::STALE_NAN } else { value };
        self.labels.clear();
        self.labels.push(Label { name: Cow::Borrowed(b"__name__"), value: name });
        for l in labels {
            self.labels.push(Label { name: self.naming.label_name(&l.name), value: l.value.clone() });
        }
        self.size += self.labels.iter().map(|l| l.name.len() + l.value.len()).sum::<usize>();
        self.wr.push_series(&self.labels, &[Sample { value, timestamp: (timestamp_nsecs / 1_000_000) as i64 }]);
        self.series += 1;
        if self.size > FLUSH_SIZE {
            self.flush();
        }
    }

    fn push_metric_metadata(&mut self, mm: &MetricMetadata<'a>) {
        let name = self.naming.metric_name(mm);
        if !self.seen_metadata.insert(name.clone()) {
            return;
        }
        self.size += name.len() + mm.description.len() + mm.unit.len();
        self.wr.metadata.push(prompb::MetricMetadata {
            metric_family_name: name,
            help: Cow::Borrowed(mm.description),
            unit: Cow::Borrowed(mm.unit),
            metric_type: mm.metric_type,
            ..Default::default()
        });
    }
}

/// Converts the body, such as a Firehose envelope, into an OTLP message.
pub type ProcessBody = fn(&[u8]) -> Result<Vec<u8>>;

/// Parses an OTLP metrics request and calls `callback` with its series and metadata.
pub fn parse_stream(
    r: impl Read,
    encoding: &str,
    process_body: Option<ProcessBody>,
    callback: impl FnMut(&WriteRequest<'_>) -> Result<()>,
) -> Result<()> {
    parse_stream_with(r, encoding, process_body, Naming::from_flags(), callback)
}

fn parse_stream_with(
    r: impl Read,
    encoding: &str,
    process_body: Option<ProcessBody>,
    naming: Naming,
    callback: impl FnMut(&WriteRequest<'_>) -> Result<()>,
) -> Result<()> {
    let max = MAX_REQUEST_SIZE.get();
    read_uncompressed_data(r, encoding, max, MAX_REQUEST_SIZE.name, |data| {
        let processed;
        let data = match process_body {
            Some(process) => {
                processed = process(data).context("cannot process request body")?;
                &processed[..]
            }
            None => data,
        };
        parse_data(data, decode_options(), naming, callback)
    })
    .context("cannot decode OpenTelemetry protocol data")
}

fn parse_data(
    data: &[u8],
    options: &DecodeMetricsOptions,
    naming: Naming,
    callback: impl FnMut(&WriteRequest<'_>) -> Result<()>,
) -> Result<()> {
    let mut ctx = Context_ {
        naming,
        wr: WriteRequest::default(),
        labels: Vec::new(),
        size: 0,
        series: 0,
        seen_metadata: HashSet::new(),
        callback,
        first_err: None,
    };
    decode_metrics_data(data, &mut ctx, options)
        .with_context(|| format!("cannot unmarshal request from {} bytes", data.len()))?;
    if ctx.series > 0 {
        ctx.flush();
    }
    match ctx.first_err {
        Some(e) => Err(anyhow!(e).context("errors happened during parsing, the first error")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
