//! `lib/protoparser/datadogv1`: DataDog `/api/v1/series`.
pub mod stream;

use crate::protoparser::go_int64;
use anyhow::{Result, anyhow};
use esm_util::fasttime;

use crate::gojson::{Decoder, is_field};
use crate::quote_bytes;

/// A `[seconds, value]` pair.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point(pub f64, pub f64);

impl Point {
    /// The timestamp in milliseconds.
    pub fn timestamp(&self) -> i64 {
        go_int64(self.0 * 1000.0)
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

fn point(d: &mut Decoder, p: &mut Point) -> Result<()> {
    let n = d.array("datadogv1.Point", |d, i| match i {
        0 => d.float64(&mut p.0),
        1 => d.float64(&mut p.1),
        _ => {
            d.skip();
            Ok(())
        }
    })?;
    // Go zeroes the elements of a fixed size array that the JSON array lacks.
    if n.is_some_and(|n| n < 2) {
        p.1 = 0.0;
    }
    if n == Some(0) {
        p.0 = 0.0;
    }
    Ok(())
}

fn series(d: &mut Decoder, s: &mut Series) -> Result<()> {
    d.object("datadogv1.Series", |d, key| {
        if is_field(key, "metric") {
            d.string(&mut s.metric)
        } else if is_field(key, "host") {
            d.string(&mut s.host)
        } else if is_field(key, "device") {
            d.string(&mut s.device)
        } else if is_field(key, "points") {
            d.slice(&mut s.points, point)
        } else if is_field(key, "tags") {
            d.slice(&mut s.tags, |d, tag| d.string(tag))
        } else {
            d.skip();
            Ok(())
        }
    })?;
    Ok(())
}

fn request(b: &[u8]) -> Result<Request> {
    let mut d = Decoder::new(b)?;
    let mut req = Request::default();
    d.object("datadogv1.Request", |d, key| {
        if is_field(key, "series") {
            d.slice(&mut req.series, series)
        } else {
            d.skip();
            Ok(())
        }
    })?;
    Ok(req)
}

impl Request {
    /// Parses the JSON request body. Points without a positive timestamp get the current time.
    pub fn unmarshal(b: &[u8]) -> Result<Request> {
        let mut req = request(b).map_err(|e| anyhow!("cannot unmarshal {}: {e:#}", quote_bytes(b)))?;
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
