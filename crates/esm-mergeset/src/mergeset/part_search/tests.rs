use std::time::Duration;

use esm_testutil::with_go_timeout;

use super::*;
use crate::mergeset::block_stream_writer::BlockStreamWriter;
use crate::mergeset::inmemory_part::InmemoryPart;
use crate::mergeset::part_header::PartHeader;
use crate::mergeset::testutil::{Rand, merge_test_parts, new_test_inmemory_parts};

#[test]
fn part_search() {
    let mut r = Rand::new(1);
    let (parts, items) = new_test_inmemory_parts(&mut r, 10, 4000);
    let (part, items_merged) = merge_test_parts(&parts, -3);
    assert_eq!(items_merged, items.len() as u64);
    let pw = PartWrapper::for_test(part);

    // Serial test, and then a concurrent one.
    check_part_search(&mut r, &pw, &items);
    with_go_timeout(Duration::from_secs(5), || {
        std::thread::scope(|s| {
            for n in 0..5 {
                let (pw, items) = (&pw, &items);
                s.spawn(move || check_part_search(&mut Rand::new(n), pw, items));
            }
        });
    });
}

/// Verifies that the search returns `items` and nothing else.
fn check_tail(ps: &mut PartSearch, items: &[Vec<u8>]) {
    for (i, item) in items.iter().enumerate() {
        assert!(ps.next_item().unwrap(), "missing item at position {i}");
        assert!(ps.item() == item, "unexpected item found at position {i}");
    }
    assert!(!ps.next_item().unwrap(), "unexpected item found past the end of all the items");
}

fn check_part_search(r: &mut Rand, pw: &Arc<PartWrapper>, items: &[Vec<u8>]) {
    let mut ps = PartSearch::default();
    ps.init(Arc::clone(pw), true);

    // Search for the item smaller than the items[0]
    let first = &items[0];
    ps.seek(&first[..first.len().saturating_sub(1)]);
    check_tail(&mut ps, items);

    // Search for the item bigger than the items[len(items)-1]
    ps.seek(&[items[items.len() - 1].as_slice(), b"tail"].concat());
    assert!(!ps.next_item().unwrap(), "unexpected item found; want nothing");

    // Search for inner items
    for _ in 0..100 {
        let k = &items[r.intn(items.len())];
        ps.seek(k);
        check_tail(&mut ps, &items[items.partition_point(|item| item < k)..]);
    }

    // Search for sorted items, and then for reversely sorted items
    for item in items.iter().chain(items.iter().rev()) {
        ps.seek(item);
        assert!(ps.next_item().unwrap(), "cannot find {item:?}");
        assert_eq!(ps.item(), item, "unexpected item found");
    }
}

#[test]
fn get_inmemory_block_with_zero_size_block() {
    let mut bsw = BlockStreamWriter::new_inmemory(-3);
    let mut ph = PartHeader::default();
    for items in [&["a"][..], &["b0", "b1"]] {
        let mut ib = InmemoryBlock::default();
        assert!(items.iter().all(|item| ib.add(item.as_bytes())));
        ib.sort_items();
        ph.items_count += ib.items.len() as u64;
        let (first_item, last_item) = ib.bounds();
        if ph.blocks_count == 0 {
            ph.first_item = first_item.to_vec();
        }
        ph.last_item = last_item.to_vec();
        ph.blocks_count += 1;
        bsw.write_block(&mut ib);
    }
    let pw = PartWrapper::for_test(Part::from_inmemory(bsw.finish_inmemory(ph)));

    let mut ps = PartSearch::default();
    ps.init(Arc::clone(&pw), false);
    assert!(ps.next_index_block(&pw.p).unwrap());
    let bhs = ps.idxb.as_ref().unwrap().bhs.clone();
    assert_eq!(bhs.len(), 2, "unexpected block headers count");
    assert_eq!(bhs[0].items_block_offset, bhs[1].items_block_offset, "blocks must share itemsBlockOffset for the test");
    assert_eq!(bhs[0].items_block_size, 0, "the first block must have zero itemsBlockSize");

    // iterate 4 times in order to place block into the cache
    // storage caches it after 2 missed requests according to the flag blockcache.missesBeforeCaching=2
    for _ in 0..4 {
        ps.inmemory_block(&pw.p, 1).unwrap();
    }
    for (bh_idx, want_first_item) in [(0, "a"), (1, "b0")] {
        let block = ps.inmemory_block(&pw.p, bh_idx).unwrap();
        assert_eq!(block.items.len(), bhs[bh_idx].items_count as usize, "unexpected items count in block={bh_idx}");
        assert_eq!(block.item(0), want_first_item.as_bytes(), "unexpected item in block={bh_idx}");
    }
}

/// Blocks of identical items have no data on disk, so the next block starts at the same offset.
#[test]
fn blocks_of_identical_items_do_not_hide_the_next_block() {
    let new_part = |items: &[&[u8]]| {
        let mut ib = InmemoryBlock::default();
        assert!(items.iter().all(|item| ib.add(item)));
        Part::from_inmemory(InmemoryPart::from_block(&mut ib))
    };
    let repeated = vec![b'a'; 1000];
    let tail: [&[u8]; 3] = [b"zz0", b"zz1", b"zz2"];
    let mut parts: Vec<_> = (0..8).map(|_| new_part(&[repeated.as_slice(); 50])).collect();
    parts.push(new_part(&tail));
    let (part, _) = merge_test_parts(&parts, -3);
    let pw = PartWrapper::for_test(part);

    let mut items = vec![repeated.clone(); 400];
    items.extend(tail.iter().map(|item| item.to_vec()));
    for sparse in [false, true] {
        let mut ps = PartSearch::default();
        ps.init(Arc::clone(&pw), sparse);
        // The blocks may be cached only after a few reads.
        for _ in 0..5 {
            ps.seek(b"");
            check_tail(&mut ps, &items);
            ps.seek(b"zz1");
            check_tail(&mut ps, &items[401..]);
        }
    }
}
