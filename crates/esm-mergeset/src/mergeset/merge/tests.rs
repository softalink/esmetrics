use std::time::Duration;

use esm_testutil::with_go_timeout;

use super::*;
use crate::mergeset::part::Part;
use crate::mergeset::testutil::{Rand, merge_test_parts, new_test_inmemory_parts};

#[test]
fn merge_block_streams() {
    for blocks_to_merge in [1, 2, 3, 4, 5, 10, 20] {
        for max_items_per_block in [1, 2, 10, 100, 1000, 10000] {
            let run = move |seed| {
                let (parts, items) =
                    new_test_inmemory_parts(&mut Rand::new(seed), blocks_to_merge, max_items_per_block);
                let (part, items_merged) = merge_test_parts(&parts, -4);
                assert_eq!(items_merged, items.len() as u64, "unexpected itemsMerged");
                check_items(&part, &items);
            };
            // Serial test, and then a concurrent one.
            run(1);
            with_go_timeout(Duration::from_secs(10), || {
                std::thread::scope(|s| {
                    for n in 0..3 {
                        s.spawn(move || run(n));
                    }
                });
            });
        }
    }
}

#[test]
fn multilevel_merge() {
    // Prepare blocks to merge.
    let (parts, items) = new_test_inmemory_parts(&mut Rand::new(1), 10, 4000);

    // First level merge.
    let (part1, items_merged1) = merge_test_parts(&parts[..5], -5);
    let (part2, items_merged2) = merge_test_parts(&parts[5..], -5);
    assert_eq!(items_merged1 + items_merged2, items.len() as u64);

    // Second level merge (aka final merge).
    let (part, items_merged) = merge_test_parts(&[part1, part2], 1);
    assert_eq!(items_merged, items.len() as u64);

    // Verify the resulting part contains all the items in the correct order.
    check_items(&part, &items);
}

#[test]
fn merge_forcibly_stop() {
    let (parts, _) = new_test_inmemory_parts(&mut Rand::new(1), 20, 4000);
    let mut bsrs: Vec<_> = parts.iter().map(BlockStreamReader::from_part).collect();
    let mut bsw = BlockStreamWriter::new_inmemory(1);
    let items_merged = AtomicU64::new(0);
    let stop = AtomicBool::new(true);
    let err = super::merge_block_streams(&mut bsw, &mut bsrs, None, Some(&stop), &items_merged).unwrap_err();
    assert!(err.is::<ForciblyStopped>(), "unexpected error during merge: {err:#}");
    assert_eq!(items_merged.into_inner(), 0);
}

fn read_items(part: &Part) -> Vec<Vec<u8>> {
    let mut items = Vec::new();
    let mut bsr = BlockStreamReader::from_part(part);
    while bsr.next_block().unwrap() {
        let (idxb, bh) = bsr.curr_header();
        assert_eq!(bh.items_count as usize, bsr.block.items.len(), "unexpected number of items in the block");
        assert!(bh.items_count > 0, "unexpected empty block");
        assert_eq!(idxb.first_item(bh), bsr.block.item(0), "unexpected blockHeader.firstItem");
        items.extend((0..bsr.block.items.len()).map(|i| bsr.block.item(i).to_vec()));
    }
    items
}

fn check_items(part: &Part, items: &[Vec<u8>]) {
    assert_eq!(part.ph.items_count, items.len() as u64, "unexpected number of items in the part");
    assert_eq!(part.ph.first_item, items[0], "unexpected first item");
    assert_eq!(part.ph.last_item, items[items.len() - 1], "unexpected last item");
    assert!(read_items(part) == items, "unequal items");
}

#[test]
fn prepare_block_transforms_items() {
    let (parts, mut items) = new_test_inmemory_parts(&mut Rand::new(1), 5, 1000);
    // Drop duplicates, similarly to what lib/storage does.
    let prepare_block: PrepareBlockCallback = Arc::new(|data: &mut Vec<u8>, items: &mut Vec<Item>| {
        items.dedup_by(|a, b| a.bytes(data) == b.bytes(data));
    });
    let mut bsrs: Vec<_> = parts.iter().map(BlockStreamReader::from_part).collect();
    let mut bsw = BlockStreamWriter::new_inmemory(1);
    let items_merged = AtomicU64::new(0);
    let ph = super::merge_block_streams(&mut bsw, &mut bsrs, Some(&prepare_block), None, &items_merged).unwrap();
    assert_eq!(items_merged.into_inner(), items.len() as u64);
    let part = Part::from_inmemory(bsw.finish_inmemory(ph));
    assert!(part.ph.items_count < items.len() as u64);
    // Equal items may be left in adjacent blocks.
    let mut got = read_items(&part);
    got.dedup();
    items.dedup();
    assert!(got == items, "unequal items");
}
