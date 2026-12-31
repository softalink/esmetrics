use std::collections::BTreeMap;

use super::*;
use crate::protobuf::{write_bytes, write_varint};

#[derive(Default)]
struct TestPusher {
    samples: Vec<Vec<(String, String)>>,
}

impl<'a> MetricPusher<'a> for TestPusher {
    fn push_sample(&mut self, _: &MetricMetadata<'a>, _: &str, labels: &[Label<'a>], _: u64, _: f64, _: u32) {
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        self.samples.push(labels.iter().map(|l| (s(&l.name), s(&l.value))).collect());
    }

    fn push_metric_metadata(&mut self, _: &MetricMetadata<'a>) {}
}

/// A message with the length-delimited fields `parts`.
fn msg(parts: &[(u32, &[u8])]) -> Vec<u8> {
    let mut dst = Vec::new();
    for &(num, data) in parts {
        write_bytes(&mut dst, num, data);
    }
    dst
}

fn string_value(s: &str) -> Vec<u8> {
    msg(&[(1, s.as_bytes())])
}

fn key_value(k: &str, value: &[u8]) -> Vec<u8> {
    msg(&[(1, k.as_bytes()), (2, value)])
}

fn number_point(attribute: &[u8]) -> Vec<u8> {
    let mut p = msg(&[(7, attribute)]);
    write_varint(&mut p, (6 << 3) | 1);
    p.extend_from_slice(&1i64.to_le_bytes());
    write_varint(&mut p, (3 << 3) | 1);
    p.extend_from_slice(&1000u64.to_le_bytes());
    p
}

fn gauge_metric(name: &str, point: &[u8]) -> Vec<u8> {
    msg(&[(1, name.as_bytes()), (2, b"a test gauge"), (5, &msg(&[(1, point)]))])
}

#[test]
fn decode_scope_metrics() {
    let resource =
        msg(&[(1, &key_value("job", &string_value("vm"))), (1, &key_value("region", &string_value("us-east-1")))]);
    let scope = msg(&[(1, b"my-scope"), (2, b"v1.0"), (3, &key_value("env", &string_value("prod")))]);
    let point = number_point(&key_value("label1", &string_value("value1")));
    let scope_metrics = msg(&[(1, &scope), (2, &gauge_metric("my-gauge", &point))]);
    let data = msg(&[(1, &msg(&[(1, &resource), (2, &scope_metrics)]))]);

    let f = |disable_scope: bool, disable_resource: bool, list: &[&str], want: &[(&str, &str)]| {
        let options = DecodeMetricsOptions {
            disable_scope_metadata: disable_scope,
            disable_resource_attributes: disable_resource,
            resource_attributes_list: list.iter().map(|s| s.to_string()).collect(),
        };
        let mut pusher = TestPusher::default();
        decode_metrics_data(&data, &mut pusher, &options).unwrap();
        assert_eq!(pusher.samples.len(), 1);
        let got: BTreeMap<&str, &str> = pusher.samples[0].iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(got, want.iter().copied().collect());
    };

    // All scope labels and resource attributes
    f(
        false,
        false,
        &[],
        &[
            ("job", "vm"),
            ("region", "us-east-1"),
            ("scope.name", "my-scope"),
            ("scope.version", "v1.0"),
            ("scope.attributes.env", "prod"),
            ("label1", "value1"),
        ],
    );
    // All resource attributes, no scope labels
    f(true, false, &[], &[("job", "vm"), ("region", "us-east-1"), ("label1", "value1")]);
    // Only the `region` resource attribute
    f(
        false,
        true,
        &["region"],
        &[
            ("region", "us-east-1"),
            ("scope.name", "my-scope"),
            ("scope.version", "v1.0"),
            ("scope.attributes.env", "prod"),
            ("label1", "value1"),
        ],
    );
    // All resource attributes except `region`
    f(
        false,
        false,
        &["region"],
        &[
            ("job", "vm"),
            ("scope.name", "my-scope"),
            ("scope.version", "v1.0"),
            ("scope.attributes.env", "prod"),
            ("label1", "value1"),
        ],
    );
    // Only the `job` attribute
    f(true, true, &["job"], &[("job", "vm"), ("label1", "value1")]);
}

#[test]
fn decode_array_non_finite_double() {
    let double = |v: f64| {
        let mut dst = Vec::new();
        write_varint(&mut dst, (4 << 3) | 1);
        dst.extend_from_slice(&v.to_le_bytes());
        dst
    };
    let array =
        msg(&[(1, &double(f64::NAN)), (1, &double(f64::INFINITY)), (1, &double(f64::NEG_INFINITY)), (1, &double(1.5))]);
    let point = number_point(&key_value("a", &msg(&[(5, &array)])));
    let data = msg(&[(1, &msg(&[(2, &msg(&[(2, &gauge_metric("m", &point))]))]))]);

    let mut pusher = TestPusher::default();
    let options = DecodeMetricsOptions { disable_scope_metadata: true, ..Default::default() };
    decode_metrics_data(&data, &mut pusher, &options).unwrap();
    assert_eq!(pusher.samples, [vec![("a".to_owned(), r#"["NaN","+Inf","-Inf",1.5]"#.to_owned())]]);
}

/// Go rejects the request too, while an empty name is accepted.
#[test]
fn metric_without_a_name() {
    let point = number_point(&key_value("a", &string_value("b")));
    let f = |metric: &[u8]| {
        let data = msg(&[(1, &msg(&[(2, &msg(&[(2, metric)]))]))]);
        let options = DecodeMetricsOptions { disable_scope_metadata: true, ..Default::default() };
        decode_metrics_data(&data, &mut TestPusher::default(), &options).map_err(|e| format!("{e:#}"))
    };
    assert_eq!(f(&gauge_metric("", &point)), Ok(()));
    let e = f(&msg(&[(5, &msg(&[(1, &point)]))])).unwrap_err();
    assert!(e.ends_with("cannot unmarshal Metric: missing metric name"), "{e}");
}
