//! Tests of decoding data received from a node.
use std::time::Duration;

use esm_promql::searchutil::Deadline;
use esm_runtime::clock;
use esm_storage::storage::block::Block;
use esm_storage::storage::index_key::marshal_tag_value;
use esm_storage::storage::tsid::Tsid;

use super::super::found_series::{FoundSeries, Segment};
use super::super::shard::BlocksFile;
use super::*;

const TENANT: Tenant = Tenant { account_id: 7, project_id: 9 };

fn marshaled_name(parts: &[&str]) -> Vec<u8> {
    let mut name = [TENANT.account_id.to_be_bytes(), TENANT.project_id.to_be_bytes()].concat();
    parts.iter().for_each(|part| marshal_tag_value(&mut name, part.as_bytes()));
    name
}

fn marshaled_block(timestamps: &[i64]) -> Vec<u8> {
    let mut block = Block::default();
    block.init(Tsid::default(), timestamps, timestamps, 0, 64);
    block.marshal_data(0, 0);
    let mut dst = Vec::new();
    block.marshal(&mut dst);
    dst
}

fn results(name: &[u8], blocks: &[Vec<u8>], is_multi_tenant: bool) -> Results {
    let mut file = BlocksFile::new();
    let blocks: Vec<_> = blocks.iter().map(|b| file.write(b, 0).unwrap()).collect();
    file.finalize().unwrap();
    let segments = vec![Segment { name_start: 0, first_block: 0, next: 0 }];
    Results {
        tr: TimeRange { min_timestamp: 10, max_timestamp: 40 },
        found: FoundSeries { segments, names: name.to_vec(), blocks: blocks.len(), ..Default::default() },
        blocks,
        files: vec![file],
        deadline: Deadline::new(clock::now_nanos(), Duration::from_secs(60), ""),
        is_multi_tenant,
    }
}

#[test]
fn series_of_a_tenant() {
    let name = marshaled_name(&["foo", "a", "b"]);
    let blocks = [marshaled_block(&[1, 10, 20]), marshaled_block(&[15, 40, 50])];
    let mut b = Buffers::default();
    assert_eq!(results(&name, &blocks, false).unpack(0, &mut b).unwrap(), 2);
    assert_eq!(b.series.timestamps, [10, 15, 20, 40]);
    assert_eq!(b.series.values, [10.0, 15.0, 20.0, 40.0]);
    let mn = &b.series.metric_name;
    assert_eq!(mn.tenant, SeriesTenant { account_id: 7, project_id: 9 });
    assert_eq!((mn.metric_group.as_slice(), mn.tags.len()), (&b"foo"[..], 1));

    // The tenant becomes labels, and the labels of the previous series are gone.
    results(&name, &blocks, true).unpack(0, &mut b).unwrap();
    let mn = &b.series.metric_name;
    assert_eq!(mn.tenant, SeriesTenant::default());
    let label = |name: &str| String::from_utf8_lossy(mn.get_tag_value(name)).into_owned();
    assert_eq!(label("a"), "b");
    assert_eq!(label(ACCOUNT_ID_LABEL), "7");
    assert_eq!(label(PROJECT_ID_LABEL), "9");
}

/// Nothing received from a node may cause a panic.
#[test]
fn invalid_data() {
    let name = marshaled_name(&["foo", "a", "b"]);
    let timestamps: Vec<i64> = (0..50).map(|i| i * 7 + i % 5).collect();
    let block = marshaled_block(&timestamps);
    let mut b = Buffers::default();
    for i in 0..block.len() {
        for bit in 0..8 {
            let mut broken = block.clone();
            broken[i] ^= 1 << bit;
            let _ = results(&name, &[broken, block.clone()], false).unpack(0, &mut b);
        }
        assert!(results(&name, &[block[..i].to_vec()], false).unpack(0, &mut b).is_err());
    }
    for len in 0..8 {
        assert!(results(&name[..len], &[], true).unpack(0, &mut b).is_err());
    }
    for i in 0..name.len() {
        for byte in 0..=255 {
            let mut broken = name.clone();
            broken[i] = byte;
            let _ = results(&broken, &[], true).unpack(0, &mut b);
        }
    }
    // The buffers are still usable.
    results(&name, &[block], false).unpack(0, &mut b).unwrap();
    assert_eq!(b.series.timestamps, timestamps.into_iter().filter(|t| (10..=40).contains(t)).collect::<Vec<_>>());
}
