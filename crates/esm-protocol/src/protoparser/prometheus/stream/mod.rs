//! `lib/protoparser/prometheus/stream`: streaming parse of exposition data.
use std::io::Read;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use esm_runtime::clock;
use esm_runtime::metrics::{Counter, get_or_create_counter};

use super::{Metadata, Rows};
use crate::protoparser::protoparserutil::{Recycle, StreamMetrics, VecPool, get_uncompressed_reader, run_blocks};
use crate::writeconcurrencylimiter::Reader as LimitedReader;

static METRICS: LazyLock<StreamMetrics> = LazyLock::new(|| StreamMetrics::new("prometheus"));
static METADATA_READ: LazyLock<Arc<Counter>> =
    LazyLock::new(|| get_or_create_counter("vm_protoparser_metadata_read_total{type=\"prometheus\"}"));
inventory::submit! {
    esm_runtime::metrics::Init(|| {
        LazyLock::force(&METRICS);
        LazyLock::force(&METADATA_READ);
    })
}

/// The rows of a block and the buffer of their unescaped values.
#[derive(Default)]
struct State {
    rows: Rows<'static>,
    scratch: Vec<u8>,
}

impl Recycle for State {
    fn recycle(&mut self) -> bool {
        Recycle::recycle(&mut self.scratch)
    }
}

static STATES: VecPool<State> = VecPool::new();

/// Receives the message of every invalid line; `None` logs it.
pub type StreamErrLogger = Option<Arc<dyn Fn(&str) + Send + Sync>>;

/// Parses `r` and calls `callback` with blocks of rows, possibly concurrently.
///
/// Rows without a timestamp get `default_timestamp`, or the current time if it isn't positive.
pub fn parse<F>(
    r: impl Read,
    default_timestamp: i64,
    encoding: &str,
    limit_concurrency: bool,
    enable_metadata: bool,
    callback: F,
    err_logger: StreamErrLogger,
) -> Result<()>
where
    F: Fn(&Rows<'_>, &[Metadata<'_>]) -> Result<()> + Send + Sync + 'static,
{
    let r: Box<dyn Read + '_> = if limit_concurrency { Box::new(LimitedReader::new(r)?) } else { Box::new(r) };
    let reader = get_uncompressed_reader(r, encoding).context("cannot decode Prometheus text exposition data")?;
    let process = move |block: &mut Vec<u8>| {
        let State { rows, mut scratch } = STATES.get();
        let mut rows: Rows = rows.recycle();
        let mut metadata = Vec::new();
        let err_logger = err_logger.as_ref().map(|f| f.as_ref() as &dyn Fn(&str));
        if enable_metadata {
            rows.unmarshal_with_metadata(&mut metadata, block, &mut scratch, err_logger);
        } else {
            rows.unmarshal_with_err_logger(block, &mut scratch, err_logger);
        }
        METRICS.rows_read.add(rows.len() as u64);
        METADATA_READ.add(metadata.len() as u64);

        let default_timestamp = if default_timestamp > 0 { default_timestamp } else { clock::now_nanos() / 1_000_000 };
        rows.for_each_timestamp(|ts| {
            if *ts == 0 {
                *ts = default_timestamp;
            }
        });
        let res = callback(&rows, &metadata);
        drop(metadata);
        let rows = rows.recycle();
        STATES.put(State { rows, scratch });
        res
    };
    run_blocks(reader, 256 * 1024, &METRICS, "Prometheus exposition data", Arc::new(process))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use parking_lot::Mutex;

    use super::*;

    type OwnedRow = (String, Vec<(String, String)>, f64, i64);

    fn s(b: &[u8]) -> String {
        String::from_utf8_lossy(b).into_owned()
    }

    fn parse_rows(data: &[u8], encoding: &str, limit_concurrency: bool) -> Vec<OwnedRow> {
        let result = Arc::new(Mutex::new(Vec::new()));
        let dst = Arc::clone(&result);
        let callback = move |rows: &Rows<'_>, _: &[Metadata<'_>]| {
            dst.lock().extend(rows.iter().map(|r| {
                let tags = r.tags.iter().map(|t| (s(t.key), s(t.value))).collect();
                (s(r.metric), tags, r.value, r.timestamp)
            }));
            Ok(())
        };
        parse(data, 123, encoding, limit_concurrency, false, callback, None).unwrap();
        let mut rows = result.lock().clone();
        rows.sort_by(|a: &OwnedRow, b| a.0.cmp(&b.0));
        rows
    }

    #[test]
    fn test_parse() {
        let f = |data: &str, want: &[OwnedRow]| {
            assert_eq!(parse_rows(data.as_bytes(), "", true), want, "{data:?}");
            // Parse compressed stream.
            let mut zw = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            zw.write_all(data.as_bytes()).unwrap();
            assert_eq!(parse_rows(&zw.finish().unwrap(), "gzip", false), want, "compressed {data:?}");
        };
        let row = |metric: &str, value: f64, timestamp: i64| (metric.to_owned(), vec![], value, timestamp);
        f("foo 123 456", &[row("foo", 123.0, 456_000)]);
        f(
            "foo{bar=\"baz\"} 1 2\naaa{} 3 4",
            &[row("aaa", 3.0, 4000), ("foo".to_owned(), vec![("bar".to_owned(), "baz".to_owned())], 1.0, 2000)],
        );
        f("foo 23", &[row("foo", 23.0, 123)]);
    }
}
