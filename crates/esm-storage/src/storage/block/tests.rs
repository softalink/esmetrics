use esm_encoding::encoding::MarshalType;

use super::*;
use crate::go_rand::Rand;

#[test]
fn block_marshal_unmarshal_portable() {
    let mut rng = Rand::new(1);
    let mut b = Block::default();
    for i in 0..1000 {
        b.reset();
        let rows_count = rng.intn(MAX_ROWS_PER_BLOCK) + 1;
        b.timestamps = get_rand_timestamps(rows_count);
        b.values = get_rand_values(rows_count);
        b.bh.scale = rng.intn(30) as i16 - 15;
        b.bh.precision_bits = 64 - (i % 64) as u8;
        check_marshal_unmarshal_portable(&b);
    }
}

fn check_marshal_unmarshal_portable(b: &Block) {
    let rows_count = b.values.len();
    let (mut b1, mut b2) = (Block::default(), Block::default());
    b1.copy_from(b);
    let mut data = Vec::new();
    b1.marshal_portable(&mut data);
    assert_eq!(b1.rows_count(), rows_count);
    assert!(b2.unmarshal_portable(&data).unwrap().is_empty());
    compare_blocks_portable(&b2, b, &b1.bh);

    // Verify non-empty prefix and suffix
    let mut data = b"prefix".to_vec();
    b1.marshal_portable(&mut data);
    assert_eq!(b1.rows_count(), rows_count);
    data.extend_from_slice(b"suffix");
    let data = data.strip_prefix(b"prefix").unwrap();
    assert_eq!(b2.unmarshal_portable(data).unwrap(), b"suffix");
    compare_blocks_portable(&b2, b, &b1.bh);
}

fn compare_blocks_portable(b1: &Block, expected: &Block, expected_bh: &BlockHeader) {
    // The portable format has neither series ids nor offsets and sizes of the data.
    let portable = BlockHeader {
        tsid: Tsid::default(),
        timestamps_block_offset: 0,
        values_block_offset: 0,
        timestamps_block_size: 0,
        values_block_size: 0,
        ..*expected_bh
    };
    assert_eq!(b1.bh, portable);
    let precision_bits = expected_bh.precision_bits;
    assert_eq!(b1.values, get_values_for_precision_bits(&expected.values, precision_bits));
    assert_eq!(b1.timestamps, get_timestamps_for_precision_bits(&expected.timestamps, precision_bits));
    assert_eq!((b1.values.len(), b1.timestamps.len()), (expected_bh.rows_count as usize, b1.rows_count()));
}

fn get_timestamps_for_precision_bits(timestamps: &[i64], precision_bits: u8) -> Vec<i64> {
    let (mut data, mut adjusted) = (Vec::new(), Vec::new());
    let (mt, first) = encoding::marshal_timestamps(&mut data, timestamps, precision_bits);
    encoding::unmarshal_timestamps(&mut adjusted, &data, mt, first, timestamps.len()).unwrap();
    encoding::ensure_non_decreasing_sequence(&mut adjusted, timestamps[0], timestamps[timestamps.len() - 1]);
    adjusted
}

fn get_values_for_precision_bits(values: &[i64], precision_bits: u8) -> Vec<i64> {
    let (mut data, mut adjusted) = (Vec::new(), Vec::new());
    let (mt, first) = encoding::marshal_values(&mut data, values, precision_bits);
    encoding::unmarshal_values(&mut adjusted, &data, mt, first, values.len()).unwrap();
    adjusted
}

fn get_rand_values(rows_count: usize) -> Vec<i64> {
    let mut rng = Rand::new(1);
    (0..rows_count).map(|_| rng.intn(100_000) as i64 - 50_000).collect()
}

fn get_rand_timestamps(rows_count: usize) -> Vec<i64> {
    let mut rng = Rand::new(1);
    let mut ts = rng.intn(1_000_000_000) as i64;
    (0..rows_count)
        .map(|_| {
            let next = ts + rng.intn(100_000) as i64;
            std::mem::replace(&mut ts, next)
        })
        .collect()
}

#[test]
fn block_unmarshal_portable_timestamp_range() {
    let f = |min_timestamp: i64, max_timestamp: i64, precision_bits: u8, want_error: bool| {
        let bh = BlockHeader {
            min_timestamp,
            max_timestamp,
            first_value: 42,
            rows_count: 1,
            timestamps_marshal_type: MarshalType::CONST,
            values_marshal_type: MarshalType::CONST,
            precision_bits,
            ..BlockHeader::default()
        };
        let mut data = Vec::new();
        bh.marshal_portable(&mut data);
        encoding::marshal_bytes(&mut data, &[]);
        encoding::marshal_bytes(&mut data, &[]);

        let mut b = Block::default();
        let result = b.unmarshal_portable(&data);
        if want_error {
            let err = format!("{:#}", result.unwrap_err());
            assert!(err.contains("MaxTimestamp cannot be smaller than MinTimestamp"), "unexpected error: {err}");
            return;
        }
        assert!(result.unwrap().is_empty(), "unexpected tail");
        assert_eq!((b.timestamps, b.values), (vec![min_timestamp], vec![42]));
    };
    // Lossy timestamp decoding used to panic when restoring this reversed range.
    f(2000, 1000, 63, true);
    f(2000, 1000, 64, true);
    f(-1000, -2000, 63, true);

    // Equal bounds are valid, including zero and pre-epoch timestamps.
    f(1000, 1000, 63, false);
    f(1000, 1000, 64, false);
    f(0, 0, 63, false);
    f(-1000, -1000, 63, false);
}

/// A regression test for GHSA-7277-c249-gccp.
/// RowsCount=1 with NearestDelta2 or ZSTDNearestDelta2 must return an error, not panic.
#[test]
fn block_unmarshal_portable_do_s() {
    let f = |values_marshal_type: MarshalType, values_data: &[u8]| {
        // Build a portable block with RowsCount=1 and the triggering ValuesMarshalType.
        // TimestampsMarshalType=Const is safe (no minimum item count).
        let mut data = Vec::new();
        encoding::marshal_var_int64(&mut data, 0); // MinTimestamp
        encoding::marshal_var_int64(&mut data, 0); // MaxTimestamp
        encoding::marshal_var_int64(&mut data, 0); // FirstValue
        encoding::marshal_var_uint64(&mut data, 1); // RowsCount=1
        encoding::marshal_var_int64(&mut data, 0); // Scale
        data.extend_from_slice(&[MarshalType::CONST.0, values_marshal_type.0, 64]);
        encoding::marshal_bytes(&mut data, &[]); // timestampsData (empty; Const needs none)
        encoding::marshal_bytes(&mut data, values_data);
        assert!(Block::default().unmarshal_portable(&data).is_err(), "ValuesMarshalType={}", values_marshal_type.0);
    };
    // mt=5: raw NearestDelta2
    f(MarshalType::NEAREST_DELTA2, &[0x30]);
    // mt=1: ZSTDNearestDelta2
    let mut compressed = Vec::new();
    encoding::compress_zstd_level(&mut compressed, &[], 1);
    f(MarshalType::ZSTD_NEAREST_DELTA2, &compressed);
}
