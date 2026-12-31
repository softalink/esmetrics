use std::time::Duration;

use esm_testutil::with_go_timeout;

use super::*;
use crate::mergeset::inmemory_part::InmemoryPart;
use crate::mergeset::testutil::Rand;

#[test]
fn block_stream_reader_read_from_inmemory_part() {
    let mut r = Rand::new(1);
    let mut items = Vec::new();
    let mut ib = InmemoryBlock::default();
    for _ in 0..100 {
        let item = r.bytes();
        if !ib.add(&item) {
            break;
        }
        items.push(item);
    }
    items.sort_unstable();
    let part = Part::from_inmemory(InmemoryPart::from_block(&mut ib));

    // Make sure items may be read concurrently from the same part.
    with_go_timeout(Duration::from_secs(1), || {
        std::thread::scope(|s| {
            for _ in 0..5 {
                s.spawn(|| {
                    let mut bsr = BlockStreamReader::from_part(&part);
                    let mut got = Vec::new();
                    while bsr.next_block().unwrap() {
                        got.extend((0..bsr.block.items.len()).map(|i| bsr.block.item(i).to_vec()));
                    }
                    assert_eq!(got, items);
                });
            }
        });
    });
}
