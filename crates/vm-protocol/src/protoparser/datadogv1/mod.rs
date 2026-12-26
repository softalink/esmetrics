//! `lib/protoparser/datadogv1`: DataDog `/api/v1/series`.
pub mod stream;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use vm_util::fasttime;

use super::datadogutil::{array, float, object, string, strings};
use crate::quote_bytes;

/// A `[seconds, value]` pair.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point(pub f64, pub f64);

impl Point {
    /// The timestamp in milliseconds.
    pub fn timestamp(&self) -> i64 {
        (self.0 * 1000.0) as i64
    }

    pub fn value(&self) -> f64 {
        self.1
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub metric: String,
    pub host: String,
    pub device: String,
    pub points: Vec<Point>,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub series: Vec<Series>,
}

fn point(v: &Value) -> Result<Point> {
    match v {
        Value::Null => Ok(Point::default()),
        Value::Array(a) => {
            let at = |i: usize| a.get(i).map_or(Ok(0.0), float);
            Ok(Point(at(0)?, at(1)?))
        }
        _ => bail!("json: cannot unmarshal into Go value of type datadogv1.Point"),
    }
}

fn series(v: &Value) -> Result<Series> {
    if v.is_null() {
        return Ok(Series::default());
    }
    let m = object(v, "datadogv1.Series")?;
    Ok(Series {
        metric: string(m, "metric")?,
        host: string(m, "host")?,
        device: string(m, "device")?,
        points: array(m, "points")?.iter().map(point).collect::<Result<_>>()?,
        tags: strings(m, "tags")?,
    })
}

impl Request {
    /// Parses the JSON request body. Points without a positive timestamp get the current time.
    pub fn unmarshal(b: &[u8]) -> Result<Request> {
        let parse = || -> Result<Request> {
            let v: Value = serde_json::from_slice(b)?;
            if v.is_null() {
                return Ok(Request::default());
            }
            let m = object(&v, "datadogv1.Request")?;
            Ok(Request { series: array(m, "series")?.iter().map(series).collect::<Result<_>>()? })
        };
        let mut req = parse().map_err(|e| anyhow!("cannot unmarshal {}: {e:#}", quote_bytes(b)))?;
        let now = fasttime::unix_timestamp() as f64;
        for p in req.series.iter_mut().flat_map(|s| &mut s.points) {
            if p.0 <= 0.0 {
                p.0 = now;
            }
        }
        Ok(req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/3432>.
    #[test]
    fn request_unmarshal_missing_host() {
        let data = r#"{"series": [{"metric": "system.load.1", "points": [[1575317847, 0.5]]}]}"#;
        let want = Request {
            series: vec![Series {
                metric: "system.load.1".into(),
                points: vec![Point(1575317847.0, 0.5)],
                ..Default::default()
            }],
        };
        assert_eq!(Request::unmarshal(data.as_bytes()).unwrap(), want);
    }

    #[test]
    fn request_unmarshal_failure() {
        let f = |s: &str| assert!(Request::unmarshal(s.as_bytes()).is_err(), "{s:?}");
        f("");
        f("foobar");
        f(r#"{"series":123"#);
        f(r#"1234"#);
        f(r#"[]"#);
    }

    #[test]
    fn request_unmarshal_success() {
        let f = |s: &str, want: Request| assert_eq!(Request::unmarshal(s.as_bytes()).unwrap(), want, "{s}");
        f("{}", Request::default());
        f(
            r#"
{
  "series": [
    {
      "host": "test.example.com",
      "interval": 20,
      "metric": "system.load.1",
      "device": "/dev/sda",
      "points": [[
        1575317847,
        0.5
      ]],
      "tags": [
        "environment:test"
      ],
      "type": "rate"
    }
  ]
}
"#,
            Request {
                series: vec![Series {
                    host: "test.example.com".into(),
                    metric: "system.load.1".into(),
                    device: "/dev/sda".into(),
                    points: vec![Point(1575317847.0, 0.5)],
                    tags: vec!["environment:test".into()],
                }],
            },
        );
    }
}
