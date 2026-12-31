//! The parts of Go's `time` package the config and the flusher depend on.
use std::time::Duration;

use anyhow::{Context, Result};
use esm_runtime::gofmt::{Quoted, format_duration};
use esm_util::timeutil::parse_go_duration;

/// `time.Duration.String`.
pub(super) fn format_nanos(nanos: i64) -> String {
    let s = format_duration(Duration::from_nanos(nanos.unsigned_abs()));
    if nanos < 0 { format!("-{s}") } else { s }
}

/// An optional duration option of the config, in nanoseconds.
pub(super) fn duration_option(name: &str, value: &str) -> Result<Option<i64>> {
    if value.is_empty() {
        return Ok(None);
    }
    parse_go_duration(value).map(Some).with_context(|| format!("cannot parse `{name}: {}`", Quoted(value)))
}

/// Go's `time.Time.Truncate`, which counts from the year 1.
pub(super) fn truncate(nanos: i64, d: i64) -> i64 {
    const UNIX_EPOCH_NANOS_SINCE_YEAR_1: i128 = 62_135_596_800 * 1_000_000_000;
    nanos - (i128::from(nanos) + UNIX_EPOCH_NANOS_SINCE_YEAR_1).rem_euclid(i128::from(d)) as i64
}
