//! `lib/protoparser`: parsers of the ingestion protocols.
pub mod csvimport;
pub mod datadogsketches;
pub mod datadogutil;
pub mod datadogv1;
pub mod datadogv2;
pub mod gotime;
pub mod graphite;
pub mod influx;
pub mod newrelic;
pub mod native {
    pub mod stream;
}
pub mod opentelemetry {
    pub mod firehose;
    pub mod pb;
    pub mod stream;
}
pub mod opentsdb;
pub mod opentsdbhttp;
pub mod prometheus;
pub mod promremotewrite {
    pub mod stream;
}
pub mod protoparserutil;
pub mod rows;
pub mod vmimport;
pub mod zabbixconnector;

/// Go's `int64(f)` on amd64, which gives `math.MinInt64` for NaN and out of range values.
pub(crate) fn go_int64(f: f64) -> i64 {
    // 2^63, the first value too big.
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&f) { f as i64 } else { i64::MIN }
}

#[cfg(test)]
mod go_semantics_tests;
