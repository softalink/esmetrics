use super::{Label, MetricMetadata, Sample, TimeSeries, WriteRequest};
use crate::protobuf::write_varint;

const VARINT: u64 = 0;
const FIXED64: u64 = 1;
const LEN: u64 = 2;

fn varint_len(v: u64) -> usize {
    (64 - (v | 1).leading_zeros() as usize).div_ceil(7)
}

/// The size of a field holding `n` bytes. The numbers of all the fields here fit in one byte.
fn bytes_field_len(n: usize) -> usize {
    1 + varint_len(n as u64) + n
}

fn non_empty_field_len(b: &[u8]) -> usize {
    if b.is_empty() { 0 } else { bytes_field_len(b.len()) }
}

fn varint_field_len(v: u64) -> usize {
    if v == 0 { 0 } else { 1 + varint_len(v) }
}

/// Writes the start of a field holding `n` bytes.
fn write_len(dst: &mut Vec<u8>, num: u64, n: usize) {
    write_varint(dst, (num << 3) | LEN);
    write_varint(dst, n as u64);
}

fn write_non_empty(dst: &mut Vec<u8>, num: u64, b: &[u8]) {
    if !b.is_empty() {
        write_len(dst, num, b.len());
        dst.extend_from_slice(b);
    }
}

fn write_non_zero(dst: &mut Vec<u8>, num: u64, v: u64) {
    if v != 0 {
        write_varint(dst, (num << 3) | VARINT);
        write_varint(dst, v);
    }
}

fn label_len(l: &Label) -> usize {
    non_empty_field_len(&l.name) + non_empty_field_len(&l.value)
}

fn sample_len(s: &Sample) -> usize {
    (if s.value == 0.0 { 0 } else { 9 }) + varint_field_len(s.timestamp as u64)
}

fn marshal_series(dst: &mut Vec<u8>, ts: &TimeSeries) {
    let labels_len: usize = ts.labels.iter().map(|l| bytes_field_len(label_len(l))).sum();
    let samples_len: usize = ts.samples.iter().map(|s| bytes_field_len(sample_len(s))).sum();
    write_len(dst, 1, labels_len + samples_len);
    for l in ts.labels {
        write_len(dst, 1, label_len(l));
        write_non_empty(dst, 1, &l.name);
        write_non_empty(dst, 2, &l.value);
    }
    for s in ts.samples {
        write_len(dst, 2, sample_len(s));
        if s.value != 0.0 {
            write_varint(dst, (1 << 3) | FIXED64);
            dst.extend_from_slice(&s.value.to_bits().to_le_bytes());
        }
        write_non_zero(dst, 2, s.timestamp as u64);
    }
}

fn marshal_metadata(dst: &mut Vec<u8>, m: &MetricMetadata) {
    // The order of the fields matches Go's backwards writer.
    write_non_zero(dst, 12, m.project_id.into());
    write_non_zero(dst, 11, m.account_id.into());
    write_non_zero(dst, 1, m.metric_type.0.into());
    write_non_empty(dst, 2, &m.metric_family_name);
    write_non_empty(dst, 4, &m.help);
    write_non_empty(dst, 5, &m.unit);
}

/// Appends the protobuf encoding of a [`WriteRequest`] with the given contents to `dst`.
pub fn marshal_write_request<'r, 'a: 'r>(
    dst: &mut Vec<u8>,
    timeseries: impl IntoIterator<Item = TimeSeries<'r, 'a>>,
    metadata: &[MetricMetadata<'_>],
) {
    for ts in timeseries {
        marshal_series(dst, &ts);
    }
    let mut msg = Vec::new();
    for m in metadata {
        msg.clear();
        marshal_metadata(&mut msg, m);
        write_len(dst, 3, msg.len());
        dst.extend_from_slice(&msg);
    }
}

impl WriteRequest<'_> {
    /// Appends the protobuf encoding of the request to `dst`.
    pub fn marshal_protobuf(&self, dst: &mut Vec<u8>) {
        marshal_write_request(dst, self.timeseries(), &self.metadata);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_lengths() {
        for shift in 0..64 {
            for v in [1u64 << shift, (1 << shift) - 1, u64::MAX >> shift] {
                let mut dst = Vec::new();
                write_varint(&mut dst, v);
                assert_eq!(varint_len(v), dst.len(), "{v}");
            }
        }
    }
}
