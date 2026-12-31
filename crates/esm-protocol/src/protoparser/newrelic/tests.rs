// Generated from lib/protoparser/newrelic/parser_test.go.
use super::*;

fn row(tags: &[(&str, &str)], samples: &[(&str, f64)], timestamp: i64) -> Row {
    Row {
        tags: tags.iter().map(|&(k, v)| Tag { key: k.into(), value: v.into() }).collect(),
        samples: samples.iter().map(|&(n, value)| Sample { name: n.into(), value }).collect(),
        timestamp,
    }
}

#[test]
fn rows_unmarshal_failure() {
    let f = |data: &str| assert!(unmarshal_rows(data.as_bytes()).is_err(), "{data:?}");
    f("");
    f("123");
    f("[foo]");
    f(r#"{"foo":123}"#);
}

#[test]
fn rows_unmarshal_success() {
    let f = |data: &str, want: &[Row]| assert_eq!(unmarshal_rows(data.as_bytes()).unwrap(), want, "{data}");
    f("[]", &[]);
    f(
        r#"[
    {
      "EntityID":28257883748326179,
      "IsAgent":true,
      "Events":[],
      "ReportingAgentID":28257883748326179
    }]"#,
        &[],
    );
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
    f(
        r#"[
    {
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
    },
    {
      "EntityID":282579,
      "IsAgent":true,
      "Events":[
        {
          "eventType":"SystemSample",
          "timestamp":1690286061,
          "entityKey":"macbook-pro.local",
	  "diskWritesPerSecond":234.34,
          "timestamp":1690286061.433,
          "uptime":762376
        },
        {
          "eventType":"ProcessSample",
          "timestamp":1690286061987,
          "uptime":1236
        }
      ],
      "ReportingAgentID":2879
    }
    ]"#,
        &[
            row(
                &[("eventType", "SystemSample"), ("entityKey", "macbook-pro.local"), ("dc", "1")],
                &[("diskWritesPerSecond", -34.21), ("uptime", 762376.0)],
                1690286061000,
            ),
            row(
                &[("eventType", "SystemSample"), ("entityKey", "macbook-pro.local")],
                &[("diskWritesPerSecond", 234.34), ("uptime", 762376.0)],
                1690286061433,
            ),
            row(&[("eventType", "ProcessSample")], &[("uptime", 1236.0)], 1690286061987),
        ],
    );
}
