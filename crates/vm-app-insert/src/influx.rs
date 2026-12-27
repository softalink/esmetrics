//! `app/vminsert/influx`: the InfluxDB line protocol, the load path of the benchmark.
//!
//! The tags of a line are marshaled and sorted once, and all its fields are passed to the storage
//! in one call. The buffers are reused, so nothing is allocated per line or field.
use std::io::Read;
use std::sync::Arc;

use anyhow::Result;
use vm_app_storage::Sample;
use vm_http::httpserver::Request;
use vm_protocol::prompb::Label;
use vm_protocol::protoparser::influx::{Row, Rows, stream};
use vm_runtime::flag;
use vm_storage::storage::metric_name::marshal_metric_name_raw;
use vm_storage::tenant::Tenant;
use vm_storage::timeserieslimits;
use vm_util::pool::Pool;

use crate::common::{InsertCtx, protocol_metrics, recycle_vec, sort_labels_if_needed};
use crate::relabel::Relabeler;
use crate::request::{content_encoding, extra_labels};

flag!(MEASUREMENT_FIELD_SEPARATOR: String, "influxMeasurementFieldSeparator", "_".to_owned(),
    "Separator for '{measurement}{separator}{field_name}' metric name when inserted via InfluxDB line protocol");
flag!(SKIP_SINGLE_FIELD: bool, "influxSkipSingleField", false,
    "Uses '{measurement}' instead of '{measurement}{separator}{field_name}' for metric name if InfluxDB line contains only a single field");
flag!(SKIP_MEASUREMENT: bool, "influxSkipMeasurement", false,
    "Uses '{field_name}' as a metric name while ignoring '{measurement}' and '-influxMeasurementFieldSeparator'");
flag!(DB_LABEL: String, "influxDBLabel", "db".to_owned(),
    "Default label for the DB name sent over '?db={db_name}' query parameter");

protocol_metrics!(METRICS, "influx");

/// How lines are turned into series.
struct Options<'a> {
    separator: &'a str,
    skip_single_field: bool,
    skip_measurement: bool,
    db_label: &'a str,
}

impl Options<'static> {
    fn from_flags() -> Self {
        Self {
            separator: MEASUREMENT_FIELD_SEPARATOR.get(),
            skip_single_field: *SKIP_SINGLE_FIELD.get(),
            skip_measurement: *SKIP_MEASUREMENT.get(),
            db_label: DB_LABEL.get(),
        }
    }
}

/// Buffers bigger than these aren't kept for the next request.
const MAX_POOLED_GROUP_BYTES: usize = 64 * 1024;
const MAX_POOLED_SAMPLES: usize = 1024;

#[derive(Default)]
struct Scratch {
    /// The metric names of the fields of a line, one after another.
    groups: Vec<u8>,
    samples: Vec<Sample<'static>>,
}

static SCRATCH: Pool<Scratch> = Pool::new(16);

/// Inserts the data of a TCP connection or of a UDP packet.
pub(crate) fn insert_handler_for_reader(r: &mut dyn Read) -> Result<()> {
    stream::parse(r, "", true, "", "", |db, rows| insert_rows(db, rows, &[]))
}

/// Handles `/write` and the other InfluxDB write paths.
pub(crate) fn insert_handler_for_http(req: &mut Request) -> Result<()> {
    let extra_labels = Arc::new(extra_labels(req)?);
    let q = req.query();
    let precision = q.get("precision").to_owned();
    // See https://docs.influxdata.com/influxdb/v1/api/write/#operation/PostWrite
    let db = q.get("db").to_owned();
    let encoding = content_encoding(req);
    let is_stream_mode = req.header("Stream-Mode") == "1";
    stream::parse(&mut req.body, &encoding, is_stream_mode, &precision, &db, move |db, rows| {
        insert_rows(db, rows, &extra_labels)
    })
}

fn insert_rows(db: &str, rows: &Rows<'_>, extra_labels: &[Label<'static>]) -> Result<()> {
    let relabel = Relabeler::load();
    let vms = vm_app_storage::storage();
    let mut ctx = InsertCtx::new(&vms, &relabel);
    let rows_total = insert_into(&mut ctx, &Options::from_flags(), db, rows, extra_labels)?;
    METRICS.add_rows(rows_total);
    ctx.finish()
}

/// Appends the metric name of the field `key`.
#[inline]
fn append_group(dst: &mut Vec<u8>, row: &Row<'_, '_>, options: &Options<'_>, key: &[u8]) {
    let start = dst.len();
    if !options.skip_measurement {
        dst.extend_from_slice(row.measurement);
    }
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1139
    let skip_field_key = !row.measurement.is_empty() && row.fields.len() == 1 && options.skip_single_field;
    if !skip_field_key {
        if dst.len() > start {
            dst.extend_from_slice(options.separator.as_bytes());
        }
        dst.extend_from_slice(key);
    }
}

/// Returns the number of samples in `rows`.
fn insert_into<'a>(
    ctx: &mut InsertCtx<'a, '_>,
    options: &Options<'a>,
    db: &'a str,
    rows: &Rows<'a>,
    extra_labels: &'a [Label<'static>],
) -> Result<usize> {
    let has_relabeling = ctx.relabel.has_relabeling();
    let has_limits = timeserieslimits::enabled();
    let mut scratch = SCRATCH.get_or(Scratch::default);
    let mut rows_total = 0;
    for r in rows.iter() {
        rows_total += r.fields.len();
        ctx.labels.clear();
        let mut has_db_label = false;
        for tag in r.tags {
            has_db_label |= tag.key == options.db_label.as_bytes();
            if !tag.value.is_empty() {
                ctx.labels.push(Label { name: tag.key.into(), value: tag.value.into() });
            }
        }
        if !has_db_label {
            ctx.add_label(options.db_label, db);
        }
        for label in extra_labels {
            ctx.add_label(&label.name, &label.value);
        }
        if has_relabeling {
            insert_relabeled(ctx, options, &r)?;
            continue;
        }

        sort_labels_if_needed(&mut ctx.labels);
        if has_limits && timeserieslimits::is_exceeding(ctx.labels.iter().map(|l| (l.name.as_ref(), l.value.as_ref())))
        {
            continue;
        }
        ctx.name.clear();
        marshal_metric_name_raw(
            &mut ctx.name,
            Tenant {},
            ctx.labels.iter().map(|l| (l.name.as_ref(), l.value.as_ref())),
        );

        scratch.groups.clear();
        for f in r.fields {
            append_group(&mut scratch.groups, &r, options, f.key);
        }
        // The names are complete, so they can be borrowed now.
        let mut samples: Vec<Sample<'_>> = recycle_vec(std::mem::take(&mut scratch.samples));
        let mut tail = scratch.groups.as_slice();
        let prefix_len = group_prefix_len(&r, options);
        let single = !r.measurement.is_empty() && r.fields.len() == 1 && options.skip_single_field;
        for f in r.fields {
            let len = if single { tail.len() } else { prefix_len + f.key.len() };
            let (metric_group, rest) = tail.split_at(len);
            tail = rest;
            if has_limits && timeserieslimits::is_exceeding([(&b""[..], metric_group)].into_iter()) {
                continue;
            }
            // A series without any label can't be stored.
            if ctx.name.is_empty() && metric_group.is_empty() {
                continue;
            }
            samples.push(Sample { metric_group, timestamp: r.timestamp, value: f.value });
        }
        ctx.writer.write(&ctx.name, &samples)?;
        // The vector is reused for the next line.
        scratch.samples = recycle_vec(samples);
    }
    if scratch.groups.capacity() <= MAX_POOLED_GROUP_BYTES && scratch.samples.capacity() <= MAX_POOLED_SAMPLES {
        SCRATCH.put(scratch);
    }
    Ok(rows_total)
}

/// The length of the part before the field key in the metric names of a line with several fields.
fn group_prefix_len(row: &Row<'_, '_>, options: &Options<'_>) -> usize {
    if options.skip_measurement || row.measurement.is_empty() {
        0
    } else {
        row.measurement.len() + options.separator.len()
    }
}

/// Inserts the fields one by one, since relabeling may treat them differently.
fn insert_relabeled<'a>(ctx: &mut InsertCtx<'a, '_>, options: &Options<'a>, r: &Row<'_, 'a>) -> Result<()> {
    let origin = ctx.labels.clone();
    for f in r.fields {
        let mut group = Vec::new();
        append_group(&mut group, r, options, f.key);
        ctx.labels.clear();
        ctx.labels.extend_from_slice(&origin);
        if !group.is_empty() {
            ctx.labels.push(Label { name: Default::default(), value: group.into() });
        }
        if ctx.try_prepare_labels(true) {
            ctx.write_series([(r.timestamp, f.value)])?;
        }
    }
    Ok(())
}
