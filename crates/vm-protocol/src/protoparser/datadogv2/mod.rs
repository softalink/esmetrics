//! `lib/protoparser/datadogv2`: DataDog `/api/v2/series`, as JSON or protobuf.
pub mod stream;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use vm_util::fasttime;

use super::datadogutil::{array, field, float, object, string, strings};
use crate::protobuf::{Field, next_field};
use crate::quote_bytes;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// Seconds.
    pub timestamp: i64,
    pub value: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resource {
    pub name: String,
    pub r#type: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub metric: String,
    pub points: Vec<Point>,
    pub resources: Vec<Resource>,
    pub source_type_name: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub series: Vec<Series>,
}

fn json_point(v: &Value) -> Result<Point> {
    if v.is_null() {
        return Ok(Point::default());
    }
    let m = object(v, "datadogv2.Point")?;
    let timestamp = match field(m, "timestamp") {
        None => 0,
        Some(v) => v.as_i64().ok_or_else(|| anyhow!("json: cannot unmarshal into Go value of type int64"))?,
    };
    Ok(Point { timestamp, value: field(m, "value").map_or(Ok(0.0), float)? })
}

fn json_series(v: &Value) -> Result<Series> {
    if v.is_null() {
        return Ok(Series::default());
    }
    let m = object(v, "datadogv2.Series")?;
    let resource = |v: &Value| -> Result<Resource> {
        if v.is_null() {
            return Ok(Resource::default());
        }
        let m = object(v, "datadogv2.Resource")?;
        Ok(Resource { name: string(m, "name")?, r#type: string(m, "type")? })
    };
    Ok(Series {
        metric: string(m, "metric")?,
        points: array(m, "points")?.iter().map(json_point).collect::<Result<_>>()?,
        resources: array(m, "resources")?.iter().map(resource).collect::<Result<_>>()?,
        source_type_name: string(m, "source_type_name")?,
        tags: strings(m, "Tags")?,
    })
}

impl Request {
    /// Parses a JSON body. Points without a positive timestamp get the current time.
    pub fn unmarshal_json(b: &[u8]) -> Result<Request> {
        let parse = || -> Result<Request> {
            let v: Value = serde_json::from_slice(b)?;
            if v.is_null() {
                return Ok(Request::default());
            }
            let m = object(&v, "datadogv2.Request")?;
            Ok(Request { series: array(m, "series")?.iter().map(json_series).collect::<Result<_>>()? })
        };
        let mut req = parse().map_err(|e| anyhow!("cannot unmarshal {}: {e:#}", quote_bytes(b)))?;
        let now = fasttime::unix_timestamp() as i64;
        for p in req.series.iter_mut().flat_map(|s| &mut s.points) {
            if p.timestamp <= 0 {
                p.timestamp = now;
            }
        }
        Ok(req)
    }

    /// Parses a `MetricPayload` protobuf message.
    pub fn unmarshal_protobuf(mut src: &[u8]) -> Result<Request> {
        let mut req = Request::default();
        while !src.is_empty() {
            let f = next_field(&mut src).context(NEXT_FIELD)?;
            if f.num == 1 {
                let series = proto_series(bytes(&f, "cannot read series data")?).context("cannot unmarshal series")?;
                req.series.push(series);
            }
        }
        Ok(req)
    }
}

const NEXT_FIELD: &str = "cannot unmarshal next field";

fn bytes<'a>(f: &Field<'a>, err: &'static str) -> Result<&'a [u8]> {
    f.bytes().ok_or_else(|| anyhow!(err))
}

fn text(f: &Field, err: &'static str) -> Result<String> {
    bytes(f, err).map(|b| String::from_utf8_lossy(b).into_owned())
}

fn proto_series(mut src: &[u8]) -> Result<Series> {
    let mut s = Series::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context(NEXT_FIELD)?;
        match f.num {
            1 => {
                let r = proto_resource(bytes(&f, "cannot read resource data")?).context("cannot unmarshal resource")?;
                s.resources.push(r);
            }
            2 => s.metric = text(&f, "cannot unmarshal metric")?,
            3 => s.tags.push(text(&f, "cannot unmarshal tag")?),
            4 => {
                let p = proto_point(bytes(&f, "cannot read point data")?).context("cannot unmarshal point")?;
                s.points.push(p);
            }
            7 => s.source_type_name = text(&f, "cannot unmarshal source_type_name")?,
            _ => {}
        }
    }
    Ok(s)
}

fn proto_point(mut src: &[u8]) -> Result<Point> {
    let mut p = Point::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context(NEXT_FIELD)?;
        match f.num {
            1 => match f.double() {
                Some(v) => p.value = v,
                None => bail!("cannot unmarshal value"),
            },
            2 => match f.int64() {
                Some(v) => p.timestamp = v,
                None => bail!("cannot unmarshal timestamp"),
            },
            _ => {}
        }
    }
    Ok(p)
}

fn proto_resource(mut src: &[u8]) -> Result<Resource> {
    let mut r = Resource::default();
    while !src.is_empty() {
        let f = next_field(&mut src).context(NEXT_FIELD)?;
        match f.num {
            1 => r.r#type = text(&f, "cannot unmarshal type")?,
            2 => r.name = text(&f, "cannot unmarshal name")?,
            _ => {}
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_unmarshal_json_failure() {
        let f = |s: &str| assert!(Request::unmarshal_json(s.as_bytes()).is_err(), "{s:?}");
        f("");
        f("foobar");
        f(r#"{"series":123"#);
        f(r#"1234"#);
        f(r#"[]"#);
    }

    #[test]
    fn request_unmarshal_json_success() {
        let f = |s: &str, want: Request| assert_eq!(Request::unmarshal_json(s.as_bytes()).unwrap(), want, "{s}");
        f("{}", Request::default());
        f(
            r#"
{
  "series": [
    {
      "metric": "system.load.1",
      "type": 0,
      "points": [
        {
          "timestamp": 1636629071,
          "value": 0.7
        }
      ],
      "resources": [
        {
          "name": "dummyhost",
          "type": "host"
        }
      ],
      "source_type_name": "kubernetes",
      "tags": ["environment:test"]
    }
  ]
}
"#,
            Request {
                series: vec![Series {
                    metric: "system.load.1".into(),
                    points: vec![Point { timestamp: 1636629071, value: 0.7 }],
                    resources: vec![Resource { name: "dummyhost".into(), r#type: "host".into() }],
                    source_type_name: "kubernetes".into(),
                    tags: vec!["environment:test".into()],
                }],
            },
        );
    }
}
