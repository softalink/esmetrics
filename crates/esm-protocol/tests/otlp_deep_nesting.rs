//! Deeply nested attribute values must not overflow the stack. Go's stacks grow, so it parses them.
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::opentelemetry::pb::{
    DecodeMetricsOptions, MetricMetadata, MetricPusher, decode_metrics_data,
};

fn varint(dst: &mut Vec<u8>, mut n: usize) {
    while n > 127 {
        dst.push(n as u8 & 127 | 128);
        n >>= 7;
    }
    dst.push(n as u8);
}

/// A length-delimited field.
fn field(num: u8, data: &[u8]) -> Vec<u8> {
    let mut dst = vec![num << 3 | 2];
    varint(&mut dst, data.len());
    dst.extend_from_slice(data);
    dst
}

/// `MetricsData` with one gauge point and the resource attribute `k` set to `value`.
fn request(value: &[u8]) -> Vec<u8> {
    let attr = [field(1, b"k"), field(2, value)].concat();
    let point = field(1, &[0x21, 0, 0, 0, 0, 0, 0, 0, 0]);
    let metric = [field(1, b"m"), field(5, &point)].concat();
    let resource_metrics = [field(1, &field(1, &attr)), field(2, &field(2, &metric))].concat();
    field(1, &resource_metrics)
}

/// `AnyValue { kvlist_value: { a: inner } }`, `depth` times around `leaf`.
fn nested(leaf: &[u8], depth: usize) -> Vec<u8> {
    // Built backwards, as wrapping the value level by level is quadratic.
    let mut rev: Vec<u8> = leaf.iter().rev().copied().collect();
    let wrap = |rev: &mut Vec<u8>, tag: u8| {
        let mut head = vec![tag];
        varint(&mut head, rev.len());
        rev.extend(head.iter().rev());
    };
    for _ in 0..depth {
        wrap(&mut rev, 2 << 3 | 2);
        rev.extend(field(1, b"a").iter().rev());
        wrap(&mut rev, 1 << 3 | 2);
        wrap(&mut rev, 6 << 3 | 2);
    }
    rev.reverse();
    rev
}

/// Label names and values.
type Labels = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Default)]
struct Collect(Labels);

impl<'a> MetricPusher<'a> for Collect {
    fn push_sample(&mut self, _: &MetricMetadata<'a>, _: &str, labels: &[Label<'a>], _: u64, _: f64, _: u32) {
        self.0 = labels.iter().map(|l| (l.name.to_vec(), l.value.to_vec())).collect();
    }

    fn push_metric_metadata(&mut self, _: &MetricMetadata<'a>) {}
}

fn on_small_stack(body: Vec<u8>) -> Result<Labels, String> {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || {
            let options = DecodeMetricsOptions { disable_scope_metadata: true, ..Default::default() };
            let mut got = Collect::default();
            decode_metrics_data(&body, &mut got, &options).map_err(|e| format!("{e:#}"))?;
            Ok(got.0)
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn deeply_nested_kvlist() {
    let depth = 20_000;
    let labels = on_small_stack(request(&nested(&field(1, b"x"), depth))).unwrap();
    let name = format!("k{}", ".a".repeat(depth));
    assert_eq!(labels, [(name.into_bytes(), b"x".to_vec())]);
}

#[test]
fn deeply_nested_kvlist_with_broken_leaf() {
    // A string cut short: the error must be reported without overflowing either.
    let err = on_small_stack(request(&nested(&[1 << 3 | 2, 5], 20_000))).unwrap_err();
    assert!(err.contains("cannot decode KeyValueList: cannot decode KeyValue"), "{}", &err[..200]);
    assert!(err.ends_with("cannot read field from 0 bytes; need at least 5 bytes"), "{}", &err[err.len() - 200..]);
}
