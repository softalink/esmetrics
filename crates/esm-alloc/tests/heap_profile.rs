//! Heap profiles of this process. The sampling can't be started twice, so there is one test.
#![cfg(unix)]
use std::hint::black_box;
use std::io::Read;

fn profile() -> Vec<u8> {
    let gz = esm_alloc::heap_profile(&|| {}).unwrap();
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&gz[..]).read_to_end(&mut out).unwrap();
    out
}

/// The sum of the bytes in use over the samples of an encoded profile.
fn bytes_in_use(mut profile: &[u8]) -> u64 {
    fn varint(p: &mut &[u8]) -> u64 {
        let mut v = 0;
        for i in 0.. {
            let b = p[0];
            *p = &p[1..];
            v |= u64::from(b & 0x7f) << (7 * i);
            if b < 0x80 {
                break;
            }
        }
        v
    }
    /// The next field with its content, if it isn't a number.
    fn field<'a>(p: &mut &'a [u8]) -> (u64, &'a [u8]) {
        let tag = varint(p);
        if tag & 7 == 0 {
            varint(p);
            return (tag >> 3, &[]);
        }
        let len = varint(p) as usize;
        let (content, rest) = p.split_at(len);
        *p = rest;
        (tag >> 3, content)
    }
    let mut sum = 0;
    while !profile.is_empty() {
        let (2, mut sample) = field(&mut profile) else { continue };
        while !sample.is_empty() {
            if let (2, mut values) = field(&mut sample) {
                varint(&mut values);
                sum += varint(&mut values);
            }
        }
    }
    sum
}

#[test]
fn shows_the_memory_in_use() {
    const MB: u64 = 1 << 20;
    let before: Vec<Vec<u8>> = (0..64).map(|_| vec![1; MB as usize]).collect();
    // Starts the sampling, so nothing was sampled yet.
    assert!(bytes_in_use(&profile()) < 8 * MB);

    let data: Vec<Vec<u8>> = (0..64).map(|_| vec![1; MB as usize]).collect();
    let in_use = bytes_in_use(&profile());
    assert!((48 * MB..80 * MB).contains(&in_use), "{in_use}");
    drop(black_box((before, data)));
    assert!(bytes_in_use(&profile()) < 8 * MB);
}
