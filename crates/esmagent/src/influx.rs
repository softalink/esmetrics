//! `app/vmagent/influx`: the InfluxDB line protocol.
use std::io::Read;

use anyhow::Result;
use esm_http::auth::Token;
use esm_http::httpserver::Request;
use esm_protocol::prompb::{Label, Sample};
use esm_protocol::protoparser::influx::{Rows, stream};
use esm_runtime::flag;

use crate::common::{content_encoding, extra_labels, protocol_metrics};
use crate::series::{SeriesBuf, borrow_labels};

flag!(MEASUREMENT_FIELD_SEPARATOR: String, "influxMeasurementFieldSeparator", "_".to_owned(),
    "Separator for '{measurement}{separator}{field_name}' metric name when inserted via InfluxDB line protocol");
flag!(SKIP_SINGLE_FIELD: bool, "influxSkipSingleField", false,
    "Uses '{measurement}' instead of '{measurement}{separator}{field_name}' for metric name if InfluxDB line contains only a single field");
flag!(SKIP_MEASUREMENT: bool, "influxSkipMeasurement", false,
    "Uses '{field_name}' as a metric name while ignoring '{measurement}' and '-influxMeasurementFieldSeparator'");
flag!(DB_LABEL: String, "influxDBLabel", "db".to_owned(),
    "Default label for the DB name sent over '?db={db_name}' query parameter");

protocol_metrics!(METRICS, "influx", tenants);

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

/// Inserts the data of a TCP connection or of a UDP packet.
pub fn insert_handler_for_reader(r: &mut dyn Read) -> Result<()> {
    stream::parse(r, "", true, "", "", |db, rows| insert_rows(None, db, rows, &[]))
}

/// Handles `/write` and the other InfluxDB write paths.
pub fn insert_handler(at: Option<&Token>, req: &mut Request) -> Result<()> {
    let at = at.copied();
    let extra_labels = extra_labels(req)?;
    let q = req.query();
    let precision = q.get("precision").to_owned();
    // See https://docs.influxdata.com/influxdb/v1/api/write/#operation/PostWrite
    let db = q.get("db").to_owned();
    let encoding = content_encoding(req);
    let is_stream_mode = req.header("Stream-Mode") == "1";
    stream::parse(&mut req.body, &encoding, is_stream_mode, &precision, &db, move |db, rows| {
        insert_rows(at.as_ref(), db, rows, &extra_labels)
    })
}

fn insert_rows(at: Option<&Token>, db: &str, rows: &Rows<'_>, extra_labels: &[Label<'_>]) -> Result<()> {
    let options = Options::from_flags();
    let fields = Fields::new(rows, &options);
    METRICS.push(at, &fields.to_series(db, rows, extra_labels, &options).timeseries())
}

/// The metric names and samples of all the fields of the rows.
struct Fields {
    names: Vec<u8>,
    /// The end of the name of each field in `names`.
    name_ends: Vec<usize>,
    samples: Vec<Sample>,
}

impl Fields {
    fn new(rows: &Rows<'_>, options: &Options<'_>) -> Self {
        let mut fields = Self { names: Vec::new(), name_ends: Vec::new(), samples: Vec::new() };
        for r in rows.iter() {
            // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/1139
            let skip_field_key = !r.measurement.is_empty() && r.fields.len() == 1 && options.skip_single_field;
            for f in r.fields {
                if !options.skip_measurement {
                    fields.names.extend_from_slice(r.measurement);
                    if !r.measurement.is_empty() && !skip_field_key {
                        fields.names.extend_from_slice(options.separator.as_bytes());
                    }
                }
                if !skip_field_key {
                    fields.names.extend_from_slice(f.key);
                }
                fields.name_ends.push(fields.names.len());
                fields.samples.push(Sample { value: f.value, timestamp: r.timestamp });
            }
        }
        fields
    }

    /// Makes a series of every field; `rows` are the ones passed to [`Fields::new`].
    fn to_series<'a>(
        &'a self,
        db: &'a str,
        rows: &'a Rows<'_>,
        extra_labels: &'a [Label<'_>],
        options: &Options<'a>,
    ) -> SeriesBuf<'a> {
        let mut buf = SeriesBuf::default();
        let mut common_labels: Vec<Label<'a>> = Vec::new();
        let mut name_start = 0;
        let mut fields = self.name_ends.iter().zip(&self.samples);
        for r in rows.iter() {
            common_labels.clear();
            common_labels.extend(r.tags.iter().map(|tag| Label::new(tag.key, tag.value)));
            if !db.is_empty() && !r.tags.iter().any(|tag| tag.key == options.db_label.as_bytes()) {
                common_labels.push(Label::new(options.db_label, db));
            }
            common_labels.extend(borrow_labels(extra_labels));
            for (&name_end, sample) in fields.by_ref().take(r.fields.len()) {
                buf.labels.push(Label::new("__name__", &self.names[name_start..name_end]));
                buf.labels.extend_from_slice(&common_labels);
                buf.finish_series(std::slice::from_ref(sample));
                name_start = name_end;
            }
        }
        buf
    }
}

#[cfg(test)]
mod tests {
    use esm_protocol::prompb::labels_to_string;

    use super::*;

    #[test]
    fn series() {
        let f = |options: &Options<'_>, line: &str, want: &[&str]| {
            let mut rows = Rows::default();
            let mut scratch = Vec::new();
            rows.unmarshal(line.as_bytes(), &mut scratch, true).unwrap();
            let extra_labels = [Label::new("extra", "x")];
            let fields = Fields::new(&rows, options);
            let got: Vec<String> = fields
                .to_series("mydb", &rows, &extra_labels, options)
                .timeseries()
                .iter()
                .map(|ts| format!("{} {}", labels_to_string(ts.labels), ts.samples[0].value))
                .collect();
            assert_eq!(got, want, "{line:?}");
        };
        let default = || Options { separator: "_", skip_single_field: false, skip_measurement: false, db_label: "db" };
        f(
            &default(),
            "cpu,host=a usage=1,idle=2 10\nmem,db=foo used=3 10",
            &[
                r#"{__name__="cpu_usage",db="mydb",extra="x",host="a"} 1"#,
                r#"{__name__="cpu_idle",db="mydb",extra="x",host="a"} 2"#,
                r#"{__name__="mem_used",db="foo",extra="x"} 3"#,
            ],
        );
        let options = Options { skip_single_field: true, ..default() };
        f(
            &options,
            "cpu usage=1 10\ncpu usage=1,idle=2 10",
            &[
                r#"{__name__="cpu",db="mydb",extra="x"} 1"#,
                r#"{__name__="cpu_usage",db="mydb",extra="x"} 1"#,
                r#"{__name__="cpu_idle",db="mydb",extra="x"} 2"#,
            ],
        );
        let options = Options { skip_measurement: true, ..default() };
        f(&options, "cpu usage=1 10", &[r#"{__name__="usage",db="mydb",extra="x"} 1"#]);
    }
}
