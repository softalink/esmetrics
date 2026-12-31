//! The handlers of `/api/v1/export`, `/api/v1/export/csv` and `/api/v1/export/native`.
use std::sync::Once;

use anyhow::{Context, Result, anyhow};
use esm_encoding::encoding;
use esm_http::httpserver::{Request, ResponseWriter};
use esm_http::httputil;
use esm_http::netutil::is_trivial_network_error;
use esm_promql::promql::{Series, SeriesSet};
use esm_promql::searchutil::{Deadline, get_deadline_for_export};
use esm_promql::storage::MetricName;
use esm_protocol::fastfloat::parse_int64_best_effort;
use esm_runtime::flag;
use esm_runtime::gofmt::Quoted;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::SearchQuery;
use esm_storage::storage::block::Block;

use super::export_format::{
    ExportBlock, PROM_API_HEADER, append_csv_header, append_csv_lines, append_json_line, append_prom_api_footer,
    append_prom_api_line, append_prometheus_lines,
};
use super::gotime::Zone;
use super::params::{CommonParams, get_common_params, get_deadline};
use super::scalable_writer::{PerWorker, ScalableWriter};
use super::{DurationUpdater, StartTime, series_limit, with_cancel};
use crate::metric::summary;
use crate::netstorage::{NetStorage, unmarshal_metric_name};

flag!(MAX_EXPORT_SERIES: i64, "search.maxExportSeries", 10_000_000,
    "The maximum number of unique time series the storage can return for a request to the /api/v1/export* APIs. In cluster version the limit applies to each esstorage node separately. The effective limitation will be capped by the explicitly set corresponding value -search.maxUniqueTimeseries on esstorage or esmetrics side. This option allows limiting memory usage");

summary!(EXPORT_DURATION, r#"vm_request_duration_seconds{path="/api/v1/export"}"#);
summary!(EXPORT_CSV_DURATION, r#"vm_request_duration_seconds{path="/api/v1/export/csv"}"#);
summary!(EXPORT_NATIVE_DURATION, r#"vm_request_duration_seconds{path="/api/v1/export/native"}"#);

/// Turns the errors caused by a client closing the connection into success, since there is nobody to
/// report them to.
pub(super) fn ignore_trivial_network_error(result: Result<()>) -> Result<()> {
    match result {
        Err(e) if is_trivial_network_error(&format!("{e:#}")) => Ok(()),
        result => result,
    }
}

fn export_search_query(ns: &NetStorage, qt: &Tracer, deadline: &Deadline, cp: &CommonParams) -> Result<SearchQuery> {
    ns.search_query(qt, deadline, (cp.start, cp.end), &cp.filterss, series_limit(*MAX_EXPORT_SERIES.get()))
        .context("cannot obtain search query")
}

/// A source of exported samples with its args.
struct Export<'a> {
    ns: &'a NetStorage,
    deadline: &'a Deadline,
    sq: SearchQuery,
    /// Whether blocks are exported as is, instead of merging the blocks of every series.
    reduce_mem_usage: bool,
}

type ExportFn<'a> = dyn Fn(ExportBlock, usize) -> Result<()> + Sync + 'a;

/// The buffers for unpacking blocks.
#[derive(Default)]
struct Unpacked {
    mn: MetricName,
    timestamps: Vec<i64>,
    values: Vec<f64>,
}

impl Export<'_> {
    /// Calls `f` for non-empty chunks of samples.
    ///
    /// Errors of `f` are wrapped by `context`, but the ones of the search aren't.
    fn run(&self, qt: &Tracer, format: &str, context: &str, f: &ExportFn) -> Result<()> {
        if self.reduce_mem_usage {
            let qt = qt.new_child(format_args!("background export format={format}"));
            let result = self.export_blocks(&qt, f);
            qt.done();
            return ignore_trivial_network_error(result).with_context(|| context.to_owned());
        }
        let rss = self
            .ns
            .process_export_query(qt, &self.sq, self.deadline)
            .with_context(|| format!("cannot fetch data for {}", Quoted(&self.sq.to_string())))?;
        let qt = qt.new_child(format_args!("background export format={format}"));
        let export = |rs: &mut Series, worker_id: usize| {
            f(ExportBlock { mn: &rs.metric_name, timestamps: &rs.timestamps, values: &rs.values }, worker_id)
        };
        let result = Box::new(rss).run_parallel(&qt, &export);
        qt.done();
        ignore_trivial_network_error(result).with_context(|| context.to_owned())
    }

    fn export_blocks(&self, qt: &Tracer, f: &ExportFn) -> Result<()> {
        let unpacked = PerWorker::<Unpacked>::new();
        let tr = self.sq.time_range();
        let export = |metric_name: &[u8], block: &mut Block, worker_id: usize| {
            block.unmarshal_data().context("cannot unmarshal block during export")?;
            unpacked.with(worker_id, |u| {
                u.timestamps.clear();
                u.values.clear();
                block.append_rows_with_time_range_filter(&mut u.timestamps, &mut u.values, tr);
                if u.timestamps.is_empty() {
                    return Ok(());
                }
                unmarshal_metric_name(&mut u.mn, metric_name).context("cannot unmarshal metricName")?;
                f(ExportBlock { mn: &u.mn, timestamps: &u.timestamps, values: &u.values }, worker_id)
            })
        };
        self.ns.export_blocks(qt, &self.sq, self.deadline, &export)
    }
}

/// Handles `/api/v1/export/csv`.
pub fn export_csv_handler(ns: &NetStorage, start: StartTime, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    const CONTEXT: &str = "error during sending the exported csv data to remote client";
    let _duration = DurationUpdater(&EXPORT_CSV_DURATION, start);
    let cp = get_common_params(r, start, true)?;
    let deadline = get_deadline(r, start, get_deadline_for_export);
    let format = r.form_value("format").to_owned();
    if format.is_empty() {
        return Err(anyhow!(
            "missing `format` arg; see https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/#how-to-export-csv-data"
        ));
    }
    let field_names: Vec<&str> = format.split(',').collect();
    let reduce_mem_usage = httputil::get_bool(r, "reduce_mem_usage");
    with_cancel(r, &deadline, || {
        let sq = export_search_query(ns, &Tracer::default(), &deadline, &cp)?;
        let export = Export { ns, deadline: &deadline, sq, reduce_mem_usage };
        w.set_header("Content-Type", "text/csv; charset=utf-8");
        let sw = ScalableWriter::new(w);
        let mut header = Vec::new();
        append_csv_header(&mut header, &field_names);
        sw.bw.write_shared(&header).context(CONTEXT)?;
        let write = |xb: ExportBlock, worker_id: usize| {
            Ok(sw.write(worker_id, |dst| append_csv_lines(dst, xb, &field_names, Zone::Local))?)
        };
        export.run(&Tracer::default(), "csv", CONTEXT, &write)?;
        ignore_trivial_network_error(sw.flush().map_err(Into::into)).context(CONTEXT)
    })
}

/// Handles `/api/v1/export/native`.
pub fn export_native_handler(ns: &NetStorage, start: StartTime, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let _duration = DurationUpdater(&EXPORT_NATIVE_DURATION, start);
    let cp = get_common_params(r, start, true)?;
    let deadline = get_deadline(r, start, get_deadline_for_export);
    with_cancel(r, &deadline, || {
        let sq = export_search_query(ns, &Tracer::default(), &deadline, &cp)?;
        w.set_header("Content-Type", "VictoriaMetrics/native");
        let sw = ScalableWriter::new(w);
        let mut tr = Vec::with_capacity(16);
        encoding::marshal_int64(&mut tr, cp.start);
        encoding::marshal_int64(&mut tr, cp.end);
        let write = |metric_name: &[u8], block: &mut Block, worker_id: usize| {
            Ok(sw.write(worker_id, |dst| {
                append_with_size(dst, |dst| dst.extend_from_slice(metric_name));
                append_with_size(dst, |dst| block.marshal_portable(dst));
            })?)
        };
        let export = || {
            sw.bw.write_shared(&tr)?;
            ns.export_blocks(&Tracer::default(), &sq, &deadline, &write)?;
            Ok(sw.flush()?)
        };
        ignore_trivial_network_error(export()).context("error during sending native data to remote client")
    })
}

/// Appends the data written by `f`, preceded by its size as uint32.
fn append_with_size(dst: &mut Vec<u8>, f: impl FnOnce(&mut Vec<u8>)) {
    let start = dst.len();
    dst.extend_from_slice(&[0; 4]);
    f(dst);
    let size = (dst.len() - start - 4) as u32;
    dst[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

/// Handles `/api/v1/export`.
pub fn export_handler(ns: &NetStorage, start: StartTime, w: &mut ResponseWriter, r: &mut Request) -> Result<()> {
    let _duration = DurationUpdater(&EXPORT_DURATION, start);
    let cp = get_common_params(r, start, true)?;
    let deadline = get_deadline(r, start, get_deadline_for_export);
    let args = ExportArgs {
        format: r.form_value("format").to_owned(),
        max_rows_per_line: usize::try_from(parse_int64_best_effort(r.form_value_bytes("max_rows_per_line")))
            .unwrap_or(0),
        reduce_mem_usage: httputil::get_bool(r, "reduce_mem_usage"),
    };
    with_cancel(r, &deadline, || export(ns, &Tracer::default(), &deadline, w, &cp, &args))
        .with_context(|| format!("error when exporting data on the time range (start={}, end={})", cp.start, cp.end))
}

/// The args of [`export`].
#[derive(Default)]
pub(super) struct ExportArgs {
    /// `prometheus`, `promapi` or anything else for JSON lines.
    pub(super) format: String,
    /// Zero means no limit.
    pub(super) max_rows_per_line: usize,
    pub(super) reduce_mem_usage: bool,
}

/// `exportHandler`
pub(super) fn export(
    ns: &NetStorage,
    qt: &Tracer,
    deadline: &Deadline,
    w: &mut ResponseWriter,
    cp: &CommonParams,
    args: &ExportArgs,
) -> Result<()> {
    const CONTEXT: &str = "cannot send data to remote client";
    let is_prom_api = args.format == "promapi";
    let sq = export_search_query(ns, qt, deadline, cp)?;
    w.set_header(
        "Content-Type",
        if args.format == "prometheus" {
            "text/plain; charset=utf-8"
        } else {
            "application/stream+json; charset=utf-8"
        },
    );
    let sw = ScalableWriter::new(w);
    if is_prom_api {
        sw.bw.write_shared(PROM_API_HEADER.as_bytes()).context(CONTEXT)?;
    }
    let first_line = Once::new();
    let write_line = |xb: ExportBlock, worker_id: usize| -> Result<()> {
        if !is_prom_api {
            let append = if args.format == "prometheus" { append_prometheus_lines } else { append_json_line };
            return Ok(sw.write(worker_id, |dst| append(dst, xb))?);
        }
        // The first line is sent right away, since the other ones start with a comma. The other
        // workers wait for it here.
        let mut result = None;
        first_line.call_once(|| {
            let mut line = Vec::new();
            append_prom_api_line(&mut line, xb);
            result = Some(sw.bw.write_shared(&line));
        });
        match result {
            Some(result) => Ok(result.map(drop)?),
            None => Ok(sw.write(worker_id, |dst| {
                dst.push(b',');
                append_prom_api_line(dst, xb);
            })?),
        }
    };
    let write = |xb: ExportBlock, worker_id: usize| {
        let max_rows = if args.max_rows_per_line > 0 { args.max_rows_per_line } else { xb.values.len() };
        let mut chunks = xb.timestamps.chunks(max_rows).zip(xb.values.chunks(max_rows));
        chunks.try_for_each(|(timestamps, values)| write_line(ExportBlock { timestamps, values, ..xb }, worker_id))
    };
    let export = Export { ns, deadline, sq, reduce_mem_usage: args.reduce_mem_usage };
    export.run(qt, &args.format, CONTEXT, &write)?;
    let finish = || {
        sw.flush_buffers()?;
        if is_prom_api {
            let mut footer = Vec::new();
            append_prom_api_footer(&mut footer, qt);
            sw.bw.write_shared(&footer)?;
        }
        Ok(sw.flush()?)
    };
    ignore_trivial_network_error(finish()).context(CONTEXT)
}
