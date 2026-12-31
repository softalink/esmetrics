//! `lib/influxutil`: fake InfluxDB responses some clients expect.
use std::fmt::Write;

use esm_runtime::flag;
use esm_runtime::flagutil::ArrayString;

use crate::quote_bytes;

flag!(DATABASE_NAMES: ArrayString, "influx.databaseNames", ArrayString::default(),
    "Comma-separated list of database names to return from /query and /influx/query API. \
     This can be needed for accepting data from Telegraf plugins such as https://github.com/fangli/fluent-plugin-influxdb");

/// The `Content-Type` of [`write_database_names`].
pub const DATABASE_NAMES_CONTENT_TYPE: &str = "application/json";

/// Appends the response to a database list query, which TSBS and some Telegraf plugins send.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1124>.
pub fn write_database_names(dst: &mut String) {
    let names: Vec<&str> = DATABASE_NAMES.get().iter().map(String::as_str).collect();
    let names = if names.is_empty() { vec!["_internal"] } else { names };
    let values: Vec<String> = names.iter().map(|n| format!("[{}]", quote_bytes(n.as_bytes()))).collect();
    let _ = write!(
        dst,
        r#"{{"results":[{{"statement_id":0,"series":[{{"name":"databases","columns":["name"],"values":[{}]}}]}}]}}"#,
        values.join(",")
    );
}

/// The response to an InfluxDB health check.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/6653>.
pub const HEALTH_CHECK_RESPONSE: &str =
    r#"{"name":"influxdb", "message":"ready for queries and writes", "status":"pass", "checks":[]}"#;
