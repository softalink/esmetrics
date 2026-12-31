use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};

use super::super::gotime;
use crate::{fastfloat, quote_bytes as q};

/// How the time column is written.
#[derive(Clone, Debug, PartialEq)]
pub enum TimeFormat {
    UnixSeconds,
    UnixMillis,
    UnixNanos,
    Rfc3339,
    /// A Go time layout.
    Custom(String),
}

impl TimeFormat {
    /// The timestamp in milliseconds.
    pub fn parse(&self, s: &[u8]) -> Result<i64> {
        let int = |unit: &str| {
            fastfloat::parse_int64(s).with_context(|| format!("cannot parse timestamp {unit} from {}", q(s)))
        };
        match self {
            TimeFormat::UnixSeconds => {
                let n = int("seconds")?;
                let max = i64::MAX / 1000;
                if n > max {
                    bail!("too big unix timestamp in seconds: {n}; must be smaller than {max}");
                }
                Ok(n.wrapping_mul(1000))
            }
            TimeFormat::UnixMillis => int("milliseconds"),
            TimeFormat::UnixNanos => Ok(int("nanoseconds")? / 1_000_000),
            TimeFormat::Rfc3339 => gotime::parse_millis(gotime::RFC3339, &String::from_utf8_lossy(s))
                .with_context(|| format!("cannot parse time in RFC3339 from {}", q(s))),
            TimeFormat::Custom(layout) => gotime::parse_millis(layout, &String::from_utf8_lossy(s))
                .with_context(|| format!("cannot parse time in custom format {} from {}", q(layout.as_bytes()), q(s))),
        }
    }

    fn from_name(format: &str) -> Result<Self> {
        if let Some(layout) = format.strip_prefix("custom:") {
            return Ok(TimeFormat::Custom(layout.to_owned()));
        }
        Ok(match format {
            "unix_s" => TimeFormat::UnixSeconds,
            "unix_ms" => TimeFormat::UnixMillis,
            "unix_ns" => TimeFormat::UnixNanos,
            "rfc3339" => TimeFormat::Rfc3339,
            _ => bail!(
                "unknown format for time parsing: {}; supported formats: unix_s, unix_ms, unix_ns, rfc3339",
                q(format.as_bytes())
            ),
        })
    }
}

/// The meaning of one CSV column. At most one of the fields is set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnDescriptor {
    pub time_format: Option<TimeFormat>,
    pub tag_name: String,
    pub metric_name: String,
}

impl ColumnDescriptor {
    pub fn is_empty(&self) -> bool {
        self.time_format.is_none() && self.tag_name.is_empty() && self.metric_name.is_empty()
    }
}

const MAX_COLUMNS_PER_ROW: i64 = 64 * 1024;

/// Parses the `format` query arg: comma-separated `<column_pos>:<column_type>:<extension>` entries.
pub fn parse_column_descriptors(s: &str) -> Result<Vec<ColumnDescriptor>> {
    let mut by_pos = BTreeMap::new();
    let mut has_value_col = false;
    let mut has_time_col = false;
    for (i, col) in s.split(',').enumerate() {
        let n = i + 1;
        let qcol = q(col.as_bytes());
        let a: Vec<&str> = col.splitn(3, ':').collect();
        let [pos, typ, extension] = a[..] else {
            let parts: Vec<String> = a.iter().map(|p| q(p.as_bytes())).collect();
            bail!(
                "entry #{n} must have the following form: <column_pos>:<column_type>:<extension>; got [{}]",
                parts.join(" ")
            );
        };
        let pos: i64 =
            pos.parse().map_err(|e| anyhow!("cannot parse <column_pos> part from the entry #{n} {qcol}: {e}"))?;
        if pos <= 0 {
            bail!("<column_pos> cannot be smaller than 1; got {pos} for entry #{n} {qcol}");
        }
        if pos > MAX_COLUMNS_PER_ROW {
            bail!("<column_pos> cannot be bigger than {MAX_COLUMNS_PER_ROW}; got {pos} for entry #{n} {qcol}");
        }
        let mut cd = ColumnDescriptor::default();
        match typ {
            "time" => {
                if has_time_col {
                    bail!("duplicate time column has been found at entry #{n} {qcol} for {}", q(s.as_bytes()));
                }
                let format = TimeFormat::from_name(extension)
                    .with_context(|| format!("cannot parse time format from the entry #{n} {qcol}"))?;
                cd.time_format = Some(format);
                has_time_col = true;
            }
            "label" => {
                if extension.is_empty() {
                    bail!("label name cannot be empty in the entry #{n} {qcol}");
                }
                cd.tag_name = extension.to_owned();
            }
            "metric" => {
                if extension.is_empty() {
                    bail!("metric name cannot be empty in the entry #{n} {qcol}");
                }
                cd.metric_name = extension.to_owned();
                has_value_col = true;
            }
            _ => bail!("unknown <column_type>: {}; allowed values: time, metric, label", q(typ.as_bytes())),
        }
        if by_pos.insert(pos as usize - 1, cd).is_some() {
            bail!("duplicate <column_pos> {} for the entry #{n} {qcol}", pos - 1);
        }
    }
    if !has_value_col {
        bail!("missing 'metric' column in {}", q(s.as_bytes()));
    }
    let len = by_pos.keys().next_back().map_or(0, |&p| p + 1);
    let mut cds = vec![ColumnDescriptor::default(); len];
    for (pos, cd) in by_pos {
        cds[pos] = cd;
    }
    Ok(cds)
}

#[cfg(test)]
mod tests;
