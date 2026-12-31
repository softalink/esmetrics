// Generated from lib/protoparser/newrelic/stream/streamparser_test.go.
use std::io::Write;

use super::*;
use crate::protoparser::newrelic::{Sample, Tag};

fn row(tags: &[(&str, &str)], samples: &[(&str, f64)], timestamp: i64) -> Row {
    Row {
        tags: tags.iter().map(|&(k, v)| Tag { key: k.into(), value: v.into() }).collect(),
        samples: samples.iter().map(|&(n, value)| Sample { name: n.into(), value }).collect(),
        timestamp,
    }
}

#[test]
fn parse_failure() {
    let f = |req: &str| {
        let res = parse(req.as_bytes(), "", |_| panic!("unexpected call into callback"));
        assert!(res.is_err(), "{req:?}");
    };
    f("");
    f("foo");
    f("{}");
    f("[1,2,3]");
}

#[test]
fn parse_success() {
    let f = |req: &str, want: &[Row]| {
        let callback = |rows: &[Row]| {
            assert_eq!(rows, want);
            Ok(())
        };
        // Parse from uncompressed reader
        parse(req.as_bytes(), "", callback).unwrap();
        let mut zw = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        zw.write_all(req.as_bytes()).unwrap();
        parse(&zw.finish().unwrap()[..], "gzip", callback).unwrap();
    };
    f("[]", &[]);
    f(r#"[{"Events":[]}]"#, &[]);
    f(
        r#"[{
      "EntityID":28257883748326179,
      "IsAgent":true,
      "Events":[
        {
          "eventType":"SystemSample",
          "timestamp":1690286061,
          "entityKey":"macbook-pro.local",
          "dc": "1",
          "diskWritesPerSecond":-34.21,
          "uptime":762376
        }
      ],
      "ReportingAgentID":28257883748326179
}]"#,
        &[row(
            &[("eventType", "SystemSample"), ("entityKey", "macbook-pro.local"), ("dc", "1")],
            &[("diskWritesPerSecond", -34.21), ("uptime", 762376.0)],
            1690286061000,
        )],
    );
}
