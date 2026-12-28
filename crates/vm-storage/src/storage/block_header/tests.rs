use super::*;
use crate::tenant::Tenant;

#[test]
fn marshaled_block_header_size() {
    // This test makes sure marshaled format isn't changed.
    // If this test breaks then the storage format has been changed,
    // so it may become incompatible with the previously written data.
    let mut dst = Vec::new();
    BlockHeader::default().marshal(&mut dst);
    assert_eq!((dst.len(), MARSHALED_BLOCK_HEADER_SIZE), (Tenant::SIZE + 81, Tenant::SIZE + 81));
}

#[test]
fn block_header_marshal_unmarshal() {
    for i in 0..1000i64 {
        let u = i as u32;
        let bh = BlockHeader {
            tsid: Tsid { metric_id: i as u64 + 1, ..Tsid::default() },
            min_timestamp: -i * 1000 + 2,
            max_timestamp: i * 2000 + 3,
            first_value: 0,
            timestamps_block_offset: i as u64 * 12345 + 4,
            values_block_offset: i as u64 * 3243 + 5,
            timestamps_block_size: (u * 892 + 6) % MAX_BLOCK_SIZE as u32,
            values_block_size: (u * 894 + 7) % MAX_BLOCK_SIZE as u32,
            rows_count: u * 3 + 8,
            scale: (i - 434 + 9) as i16,
            timestamps_marshal_type: MarshalType(((i + 10) % 7) as u8),
            values_marshal_type: MarshalType(((i + 11) % 7) as u8),
            precision_bits: 1 + ((i + 12) % 64) as u8,
        };
        // The fields which are zero in the Go test have to survive too.
        let filled = BlockHeader {
            tsid: Tsid {
                tenant: Default::default(),
                metric_group_id: u64::MAX - i as u64,
                job_id: u,
                instance_id: !u,
                metric_id: 7,
            },
            first_value: i64::MIN + i,
            ..bh
        };
        check(&bh);
        check(&filled);
    }
}

fn check(bh: &BlockHeader) {
    let mut dst = Vec::new();
    bh.marshal(&mut dst);
    assert_eq!(dst.len(), MARSHALED_BLOCK_HEADER_SIZE);
    assert_eq!(BlockHeader::unmarshal(&dst).unwrap(), (*bh, &[][..]));

    let mut dst_new = b"foo".to_vec();
    bh.marshal(&mut dst_new);
    assert_eq!(dst_new.strip_prefix(b"foo"), Some(&dst[..]), "unexpected prefixed dst");

    dst.extend_from_slice(b"bar");
    assert_eq!(BlockHeader::unmarshal(&dst).unwrap(), (*bh, &b"bar"[..]));
}
