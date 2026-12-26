use super::{Label, MetricMetadata, Sample, TimeSeries, WriteRequest};
use crate::protobuf::{write_bytes, write_varint};

fn marshal_label(dst: &mut Vec<u8>, l: &Label) {
    if !l.name.is_empty() {
        write_bytes(dst, 1, &l.name);
    }
    if !l.value.is_empty() {
        write_bytes(dst, 2, &l.value);
    }
}

fn marshal_sample(dst: &mut Vec<u8>, s: &Sample) {
    if s.value != 0.0 {
        write_varint(dst, (1 << 3) | 1);
        dst.extend_from_slice(&s.value.to_bits().to_le_bytes());
    }
    if s.timestamp != 0 {
        write_varint(dst, 2 << 3);
        write_varint(dst, s.timestamp as u64);
    }
}

fn marshal_series(dst: &mut Vec<u8>, ts: TimeSeries, msg: &mut Vec<u8>) {
    for l in ts.labels {
        msg.clear();
        marshal_label(msg, l);
        write_bytes(dst, 1, msg);
    }
    for s in ts.samples {
        msg.clear();
        marshal_sample(msg, s);
        write_bytes(dst, 2, msg);
    }
}

fn marshal_metadata(dst: &mut Vec<u8>, m: &MetricMetadata) {
    let varint = |dst: &mut Vec<u8>, num: u64, v: u32| {
        if v != 0 {
            write_varint(dst, num << 3);
            write_varint(dst, u64::from(v));
        }
    };
    let bytes = |dst: &mut Vec<u8>, num: u32, b: &[u8]| {
        if !b.is_empty() {
            write_bytes(dst, num, b);
        }
    };
    // The order of the fields matches Go's backwards writer.
    varint(dst, 12, m.project_id);
    varint(dst, 11, m.account_id);
    varint(dst, 1, m.metric_type.0);
    bytes(dst, 2, &m.metric_family_name);
    bytes(dst, 4, &m.help);
    bytes(dst, 5, &m.unit);
}

impl WriteRequest<'_> {
    /// Appends the protobuf encoding of the request to `dst`.
    pub fn marshal_protobuf(&self, dst: &mut Vec<u8>) {
        let (mut series, mut msg) = (Vec::new(), Vec::new());
        for ts in self.timeseries() {
            series.clear();
            marshal_series(&mut series, ts, &mut msg);
            write_bytes(dst, 1, &series);
        }
        for m in &self.metadata {
            msg.clear();
            marshal_metadata(&mut msg, m);
            write_bytes(dst, 3, &msg);
        }
    }
}
