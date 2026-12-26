use super::*;
use crate::go_rand::Rand;
use crate::storage::tsid::tests::random_tsid;

#[test]
fn metaindex_row_reset() {
    let mut mr = MetaindexRow {
        tsid: Tsid { metric_id: 234, ..Tsid::default() },
        block_headers_count: 1323,
        min_timestamp: -234,
        max_timestamp: 8989,
        index_block_offset: 89439,
        index_block_size: 89984,
    };
    let empty = MetaindexRow {
        tsid: Tsid::default(),
        block_headers_count: 0,
        min_timestamp: i64::MAX,
        max_timestamp: i64::MIN,
        index_block_offset: 0,
        index_block_size: 0,
    };
    assert_ne!(mr, empty);
    mr.reset();
    assert_eq!(mr, empty);
}

#[test]
fn metaindex_row_marshal_unmarshal() {
    let mut rng = Rand::new(1);
    for _ in 0..1000 {
        let mr = MetaindexRow {
            tsid: random_tsid(&mut rng),
            block_headers_count: (rng.int63() as u32).max(1),
            min_timestamp: rng.int63() - rng.int63(),
            max_timestamp: rng.int63() - rng.int63(),
            index_block_offset: rng.int63() as u64 * 2,
            index_block_size: (rng.int63() as u32).min(2 * MAX_BLOCK_SIZE as u32),
        };
        let mut dst = Vec::new();
        mr.marshal(&mut dst);
        assert_eq!(MetaindexRow::unmarshal(&dst).unwrap(), (mr.clone(), &[][..]));

        let mut dst_new = b"foo".to_vec();
        mr.marshal(&mut dst_new);
        assert_eq!(dst_new.strip_prefix(b"foo"), Some(&dst[..]), "unexpected prefixed dst");

        dst.extend_from_slice(b"bar");
        assert_eq!(MetaindexRow::unmarshal(&dst).unwrap(), (mr, &b"bar"[..]));
    }
}
