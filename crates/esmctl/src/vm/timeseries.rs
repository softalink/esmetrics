//! Time series and their representation in the import protocol.
use std::fmt;
use std::io::{self, Write};

use esm_runtime::gofmt::{format_g, quote};

/// Long lines are split, since VictoriaMetrics allocates memory for the whole JSON line and processes it in one go.
const MAX_SAMPLES_PER_LINE: usize = 10_000;

/// A time series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimeSeries {
    pub name: String,
    pub label_pairs: Vec<LabelPair>,
    pub timestamps: Vec<i64>,
    /// As many as `timestamps`.
    pub values: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LabelPair {
    pub name: String,
    pub value: String,
}

/// The user-readable name with the labels.
impl fmt::Display for TimeSeries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if self.label_pairs.is_empty() {
            return Ok(());
        }
        let labels: Vec<String> = self.label_pairs.iter().map(|l| format!("{}={}", l.name, quote(&l.value))).collect();
        write!(f, "{{{}}}", labels.join(","))
    }
}

/// `%v` of a float.
fn write_value(w: &mut impl Write, v: f64) -> io::Result<()> {
    // Most values are small integers.
    let int = v as i32;
    if f64::from(int).to_bits() == v.to_bits() && int.unsigned_abs() < 1_000_000 {
        return write!(w, "{int}");
    }
    w.write_all(format_g(v).as_bytes())
}

impl TimeSeries {
    /// Writes the samples as JSON lines like
    /// `{"metric":{"__name__":"cpu_usage_guest","arch":"x64"},"timestamps":[1567296000000,1567296010000],"values":[1,66]}`.
    pub fn write(&self, w: &mut impl Write) -> io::Result<()> {
        let timestamps = self.timestamps.chunks(MAX_SAMPLES_PER_LINE);
        for (timestamps, values) in timestamps.zip(self.values.chunks(MAX_SAMPLES_PER_LINE)) {
            write!(w, "{{\"metric\":{{\"__name__\":{}", quote(&self.name))?;
            for l in &self.label_pairs {
                write!(w, ",{}:{}", quote(&l.name), quote(&l.value))?;
            }
            w.write_all(b"},\"timestamps\":[")?;
            for (i, t) in timestamps.iter().enumerate() {
                write!(w, "{}{t}", if i > 0 { "," } else { "" })?;
            }
            w.write_all(b"],\"values\":[")?;
            for (i, &v) in values.iter().enumerate() {
                if i > 0 {
                    w.write_all(b",")?;
                }
                write_value(w, v)?;
            }
            w.write_all(b"]}\n")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(ts: &TimeSeries) -> String {
        let mut b = Vec::new();
        ts.write(&mut b).unwrap();
        String::from_utf8(b).unwrap()
    }

    fn foo(timestamps: &[i64], values: &[f64]) -> TimeSeries {
        TimeSeries {
            name: "foo".to_owned(),
            label_pairs: vec![LabelPair { name: "key".to_owned(), value: "val".to_owned() }],
            timestamps: timestamps.to_vec(),
            values: values.to_vec(),
        }
    }

    #[test]
    fn time_series_write() {
        let f = |timestamps: &[i64], values: &[f64], expected: &str| {
            assert_eq!(write(&foo(timestamps, values)).trim(), expected);
        };

        // one datapoint
        f(
            &[1577877162200],
            &[1.0],
            r#"{"metric":{"__name__":"foo","key":"val"},"timestamps":[1577877162200],"values":[1]}"#,
        );

        // multiple samples
        f(
            &[1577877162200, 15778771622400, 15778771622600],
            &[1.0, 1.6263, 32.123],
            r#"{"metric":{"__name__":"foo","key":"val"},"timestamps":[1577877162200,15778771622400,15778771622600],"values":[1,1.6263,32.123]}"#,
        );

        // no samples
        f(&[], &[], "");

        // inf values
        f(
            &[1577877162200, 1577877162200, 1577877162200],
            &[0.0, f64::NEG_INFINITY, f64::INFINITY],
            r#"{"metric":{"__name__":"foo","key":"val"},"timestamps":[1577877162200,1577877162200,1577877162200],"values":[0,-Inf,+Inf]}"#,
        );
    }

    #[test]
    fn writes_values_like_go() {
        let values =
            [1e8, 123456789.0, 1e21, 0.00001, 100000.0, 999999.0, 1000000.0, -1e6, -0.0, f64::NAN, 5e-324, 123456.7];
        let mut got = Vec::new();
        for v in values {
            write_value(&mut got, v).unwrap();
            got.push(b' ');
        }
        let want = "1e+08 1.23456789e+08 1e+21 1e-05 100000 999999 1e+06 -1e+06 -0 NaN 5e-324 123456.7 ";
        assert_eq!(String::from_utf8(got).unwrap(), want);
    }

    #[test]
    fn splits_long_series() {
        let n = MAX_SAMPLES_PER_LINE as i64;
        let timestamps: Vec<i64> = (0..2 * n + 1).collect();
        let values: Vec<f64> = timestamps.iter().map(|&t| t as f64).collect();
        let lines = write(&foo(&timestamps, &values));
        let lines: Vec<&str> = lines.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[1].contains(&format!("\"timestamps\":[{n},")));
        assert!(lines[2].ends_with(&format!("\"timestamps\":[{0}],\"values\":[{0}]}}", 2 * n)));
    }

    #[test]
    fn displays_labels() {
        assert_eq!(foo(&[], &[]).to_string(), "foo{key=\"val\"}");
        assert_eq!(TimeSeries { name: "a".to_owned(), ..TimeSeries::default() }.to_string(), "a");
    }
}
