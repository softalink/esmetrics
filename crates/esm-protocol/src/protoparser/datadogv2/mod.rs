//! `lib/protoparser/datadogv2`: DataDog `/api/v2/series`, as JSON or protobuf.
pub mod stream;

use anyhow::{Context, Result, anyhow, bail};
use esm_util::fasttime;

use crate::gojson::{Decoder, is_field};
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
    pub name: Vec<u8>,
    pub r#type: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub metric: Vec<u8>,
    pub points: Vec<Point>,
    pub resources: Vec<Resource>,
    pub source_type_name: Vec<u8>,
    pub tags: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub series: Vec<Series>,
}

/// Decodes a JSON string, which the decoder has made valid UTF-8, into the bytes of a field.
fn json_string(d: &mut Decoder, dst: &mut Vec<u8>) -> Result<()> {
    // Lossless: a JSON body only holds what an earlier call stored.
    let mut s = String::from_utf8_lossy(dst).into_owned();
    d.string(&mut s)?;
    *dst = s.into_bytes();
    Ok(())
}

fn json_point(d: &mut Decoder, p: &mut Point) -> Result<()> {
    d.object("datadogv2.Point", |d, key| {
        if is_field(key, "timestamp") {
            d.int64(&mut p.timestamp)
        } else if is_field(key, "value") {
            d.float64(&mut p.value)
        } else {
            d.skip();
            Ok(())
        }
    })?;
    Ok(())
}

fn json_resource(d: &mut Decoder, r: &mut Resource) -> Result<()> {
    d.object("datadogv2.Resource", |d, key| {
        if is_field(key, "name") {
            json_string(d, &mut r.name)
        } else if is_field(key, "type") {
            json_string(d, &mut r.r#type)
        } else {
            d.skip();
            Ok(())
        }
    })?;
    Ok(())
}

fn json_series(d: &mut Decoder, s: &mut Series) -> Result<()> {
    d.object("datadogv2.Series", |d, key| {
        if is_field(key, "metric") {
            json_string(d, &mut s.metric)
        } else if is_field(key, "points") {
            d.slice(&mut s.points, json_point)
        } else if is_field(key, "resources") {
            d.slice(&mut s.resources, json_resource)
        } else if is_field(key, "source_type_name") {
            json_string(d, &mut s.source_type_name)
        } else if is_field(key, "Tags") {
            d.slice(&mut s.tags, json_string)
        } else {
            d.skip();
            Ok(())
        }
    })?;
    Ok(())
}

fn json_request(b: &[u8]) -> Result<Request> {
    let mut d = Decoder::new(b)?;
    let mut req = Request::default();
    d.object("datadogv2.Request", |d, key| {
        if is_field(key, "series") {
            d.slice(&mut req.series, json_series)
        } else {
            d.skip();
            Ok(())
        }
    })?;
    Ok(req)
}

impl Request {
    /// Parses a JSON body. Points without a positive timestamp get the current time.
    pub fn unmarshal_json(b: &[u8]) -> Result<Request> {
        let mut req = json_request(b).map_err(|e| anyhow!("cannot unmarshal {}: {e:#}", quote_bytes(b)))?;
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

fn text(f: &Field, err: &'static str) -> Result<Vec<u8>> {
    bytes(f, err).map(<[u8]>::to_vec)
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
