use super::*;
use crate::tsdb::histogram::Bucket;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn bits(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

/// Formats the samples like `testdata/generate/main.go`.
fn dump(encoding: u8, data: &[u8]) -> Result<String> {
    let mut out = String::new();
    let mut it = ChunkIter::new(encoding, data)?;
    while let Some(value_type) = it.next()? {
        out += &format!(" {}=", it.timestamp());
        if value_type == ValueType::Float {
            out += &bits(it.value());
            continue;
        }
        let h = it.float_histogram()?;
        out += &format!("{}/{}/{}", bits(h.count), bits(h.zero_count), bits(h.sum));
        for Bucket { lower, upper, count } in h.buckets()? {
            out += &format!("/{}:{}:{}", bits(lower), bits(upper), bits(count));
        }
    }
    Ok(out)
}

/// The chunks were written and decoded by the code of Prometheus.
fn chunks() -> Vec<(u8, Vec<u8>, String)> {
    let lines = include_str!("../../../testdata/tsdb/chunks.txt").lines().map(|line| {
        let (encoding, rest) = line.split_once(' ').unwrap();
        let (data, _) = rest.split_once(' ').unwrap_or((rest, ""));
        (encoding.parse().unwrap(), unhex(data), rest[data.len()..].to_owned())
    });
    lines.collect()
}

#[test]
fn decodes_like_go() {
    let chunks = chunks();
    assert_eq!(chunks.len(), 2 * 24 + 4 * 27);
    for (i, (encoding, data, want)) in chunks.iter().enumerate() {
        assert_eq!(&dump(*encoding, data).unwrap(), want, "line {}", i + 1);
    }
}

#[test]
fn corrupted_chunks_do_not_panic() {
    for (encoding, data, _) in chunks() {
        for len in 0..data.len() {
            let _ = dump(encoding, &data[..len]);
        }
        for i in 0..data.len().min(300) {
            for flip in [0x01, 0x80, 0xff] {
                let mut data = data.clone();
                data[i] ^= flip;
                let _ = dump(encoding, &data);
                // As if the chunk had another encoding.
                let _ = dump(encoding % 6 + 1, &data);
            }
        }
    }
    assert!(dump(0, &[0; 10]).is_err());
    assert!(dump(7, &[0; 10]).is_err());
}
